//! The IOP's USB host controller: an OHCI one (the Open Host Controller
//! Interface's registers, at 0x1F801600), with its root hub's two ports.
//!
//! Games load Sony's USB driver for keyboards, cameras, headsets and the
//! like, and its start waits for the controller: once it resets it (bit
//! HCR of HcCommandStatus), until the bit clears. Without a controller the
//! bit stayed set, the module never finished loading, and the game waited
//! for it forever (ten games of a library of 46).
//!
//! Each frame (a millisecond) the controller writes its number to the
//! HCCA, walks the endpoint lists the driver keeps in the IOP's memory
//! (the periodic ones from the HCCA's table, isochronous included, then
//! control and bulk), does their transfer descriptors with the device
//! plugged into its root hub (`Hub`: SingStar's microphones, or nothing),
//! retires them to the done queue, and raises its interrupts (start of
//! frame, done queue written back, root hub changes, frame number
//! overflow) when the driver enables them.

use crate::iop::Intc;

/// IOP interrupt source (bit of I_STAT).
pub const IRQ: u32 = 22;

/// IOP cycles a USB frame (a millisecond) lasts.
const FRAME_CYCLES: u64 = 36_864;

// Registers (offsets).
const REVISION: u32 = 0x00;
const CONTROL: u32 = 0x04;
const COMMAND_STATUS: u32 = 0x08;
const INTERRUPT_STATUS: u32 = 0x0C;
const INTERRUPT_ENABLE: u32 = 0x10;
const INTERRUPT_DISABLE: u32 = 0x14;
const HCCA: u32 = 0x18;
const CONTROL_HEAD: u32 = 0x20;
const BULK_HEAD: u32 = 0x28;
const DONE_HEAD: u32 = 0x30;
const FM_INTERVAL: u32 = 0x34;
const FM_REMAINING: u32 = 0x38;
const FM_NUMBER: u32 = 0x3C;
const LS_THRESHOLD: u32 = 0x44;
const RH_DESCRIPTOR_A: u32 = 0x48;
const RH_STATUS: u32 = 0x50;
const RH_PORT_STATUS: u32 = 0x54;
const PORTS: u32 = 2;

/// HcControl's functional state, and the operational one.
const HCFS: u32 = 3 << 6;
const OPERATIONAL: u32 = 2 << 6;
const SUSPEND: u32 = 3 << 6;
/// HcControl's list enables: periodic, isochronous, control, bulk.
const PLE: u32 = 1 << 2;
const IE: u32 = 1 << 3;
const CLE: u32 = 1 << 4;
const BLE: u32 = 1 << 5;
/// HcCommandStatus: the control and bulk lists filled.
const CLF: u32 = 1 << 1;
const BLF: u32 = 1 << 2;
/// Interrupts: done queue written back, start of frame, frame number
/// overflow, root hub status change, master enable.
const WDH: u32 = 1 << 1;
const SF: u32 = 1 << 2;
const FNO: u32 = 1 << 5;
const RHSC: u32 = 1 << 6;
const MIE: u32 = 1 << 31;
/// A port's status: connected, enabled, suspended, reset under way,
/// powered; its changes (connection, enable, suspend, over-current,
/// reset), written 1 to clear.
const CCS: u32 = 1 << 0;
const PES: u32 = 1 << 1;
const PSS: u32 = 1 << 2;
const PPS: u32 = 1 << 8;
const CSC: u32 = 1 << 16;
const PSSC: u32 = 1 << 18;
const PRSC: u32 = 1 << 20;
const CHANGES: u32 = 0x001F_0000;

/// Condition codes.
const NO_ERROR: u32 = 0;
const STALL: u32 = 4;
const NOT_RESPONDING: u32 = 5;
const DATA_OVERRUN: u32 = 8;
const DATA_UNDERRUN: u32 = 9;

/// Endpoints and descriptors walked at most a list (a guard against a
/// list that loops).
const WALK: usize = 256;

/// A device's answer to a transaction: the bytes moved, or a refusal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    Data(usize),
    Nak,
    Stall,
}

/// What can be plugged into a port.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub enum Device {
    Microphones(Box<crate::usbmic::Microphones>),
}

impl Device {
    fn address(&self) -> u8 {
        match self {
            Device::Microphones(m) => m.address(),
        }
    }
    fn reset(&mut self) {
        match self {
            Device::Microphones(m) => m.reset(),
        }
    }
    fn setup(&mut self, setup: [u8; 8]) -> Reply {
        match self {
            Device::Microphones(m) => m.setup(setup),
        }
    }
    fn input(&mut self, endpoint: u8, buf: &mut [u8]) -> Reply {
        match self {
            Device::Microphones(m) => m.input(endpoint, buf),
        }
    }
    fn output(&mut self, endpoint: u8, data: &[u8]) -> Reply {
        match self {
            Device::Microphones(m) => m.output(endpoint, data),
        }
    }
    fn stream(&mut self, endpoint: u8, buf: &mut [u8]) -> usize {
        match self {
            Device::Microphones(m) => m.stream(endpoint, buf),
        }
    }
}

/// A root hub port: its status (`CCS`...) and what is plugged in.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Port {
    status: u32,
    pub device: Option<Device>,
}

/// The root hub's ports and the done queue. Saved apart from the
/// registers (format 12, see `Ps2::save_core`): older states have nothing
/// plugged in.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Hub {
    pub ports: [Port; PORTS as usize],
    /// Descriptors retired and not yet written back to the HCCA, and the
    /// frames left before they are (7: not until one asks).
    done: u32,
    delay: u8,
}

impl Default for Hub {
    fn default() -> Self {
        Self {
            ports: Default::default(),
            done: 0,
            delay: 7,
        }
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Ohci {
    /// Registers by offset / 4 (those kept as written, and the state).
    regs: [u32; 0x20],
    /// IOP cycles into the current frame.
    cycles: u64,
    /// The interrupt line, as last raised (raised again on a new cause).
    raised: bool,
    /// The root hub's ports, the done queue.
    #[serde(skip)]
    pub hub: Hub,
    /// Diagnostics: general descriptors retired, isochronous packets,
    /// isochronous descriptors retired, done queue write-backs, NAKs.
    #[serde(skip)]
    pub counts: [u64; 5],
    /// The IOP's memory written (start, length) since the last `take`.
    #[serde(skip)]
    pub written: Vec<(usize, usize)>,
    /// Diagnostics: accesses (write, offset, value), the first 256.
    #[serde(skip)]
    pub log: Vec<(bool, u32, u32)>,
}

impl Default for Ohci {
    fn default() -> Self {
        let mut o = Self {
            regs: [0; 0x20],
            cycles: 0,
            raised: false,
            hub: Hub::default(),
            counts: [0; 5],
            written: Vec::new(),
            log: Vec::new(),
        };
        o.reset();
        o
    }
}

impl Ohci {
    /// The registers after a reset (hardware or HCR): suspended, the
    /// frame interval and thresholds at their defaults.
    fn reset(&mut self) {
        let hcca = self.regs[(HCCA / 4) as usize];
        self.regs = [0; 0x20];
        self.regs[(HCCA / 4) as usize] = hcca;
        self.regs[(CONTROL / 4) as usize] = SUSPEND;
        self.regs[(FM_INTERVAL / 4) as usize] = 0x2EDF;
        self.regs[(LS_THRESHOLD / 4) as usize] = 0x628;
        // Two ports, not power switched (always powered), and the time to
        // power good.
        self.regs[(RH_DESCRIPTOR_A / 4) as usize] = PORTS | 1 << 9 | 1 << 24;
        self.cycles = 0;
        self.raised = false;
        self.hub.done = 0;
        self.hub.delay = 7;
        // The ports keep their devices: a connection to report again.
        for port in &mut self.hub.ports {
            port.status = if port.device.is_some() { CCS | CSC } else { 0 };
        }
        if self.hub.ports.iter().any(|p| p.status & CHANGES != 0) {
            self.regs[(INTERRUPT_STATUS / 4) as usize] |= RHSC;
        }
    }

    /// Plugs `device` into a port (0 or 1), or unplugs it (`None`).
    pub fn plug(&mut self, port: usize, device: Option<Device>) {
        let p = &mut self.hub.ports[port];
        p.status = if device.is_some() { CCS } else { 0 } | CSC;
        p.device = device;
        self.regs[(INTERRUPT_STATUS / 4) as usize] |= RHSC;
    }

    /// The microphones, when plugged in.
    pub fn microphones_ref(&self) -> Option<&crate::usbmic::Microphones> {
        self.hub
            .ports
            .iter()
            .find_map(|p| p.device.as_ref().map(|Device::Microphones(m)| &**m))
    }

    pub fn microphones(&mut self) -> Option<&mut crate::usbmic::Microphones> {
        self.hub
            .ports
            .iter_mut()
            .find_map(|p| p.device.as_mut().map(|Device::Microphones(m)| &mut **m))
    }

    fn reg(&self, offset: u32) -> u32 {
        self.regs.get((offset / 4) as usize).copied().unwrap_or(0)
    }

    pub fn read(&mut self, offset: u32) -> u32 {
        let v = match offset {
            REVISION => 0x10,
            INTERRUPT_DISABLE => self.reg(INTERRUPT_ENABLE),
            FM_REMAINING => {
                let left = FRAME_CYCLES.saturating_sub(self.cycles);
                (left * u64::from(self.reg(FM_INTERVAL) & 0x3FFF) / FRAME_CYCLES) as u32
            }
            DONE_HEAD => self.hub.done,
            o if (RH_PORT_STATUS..RH_PORT_STATUS + 4 * PORTS).contains(&o) => {
                PPS | self.hub.ports[((o - RH_PORT_STATUS) / 4) as usize].status
            }
            o => self.reg(o),
        };
        self.note(false, offset, v);
        v
    }

    pub fn write(&mut self, offset: u32, v: u32, intc: &mut Intc) {
        self.note(true, offset, v);
        let i = (offset / 4) as usize;
        match offset {
            REVISION | FM_REMAINING | FM_NUMBER => {}
            COMMAND_STATUS => {
                // HCR: a reset, done at once (the bit reads 0 again).
                if v & 1 != 0 {
                    self.reset();
                }
                self.regs[i] |= v & 0x0003_000E;
            }
            // Written 1 to clear.
            INTERRUPT_STATUS => self.regs[i] &= !v,
            INTERRUPT_ENABLE => self.regs[i] |= v,
            INTERRUPT_DISABLE => self.regs[(INTERRUPT_ENABLE / 4) as usize] &= !v,
            HCCA => self.regs[i] = v & !0xFF,
            RH_STATUS => {
                // Its change bits are written 1 to clear; nothing else to
                // keep (no power switching, no over-current).
                self.regs[i] &= !(v & 0x0002_0000);
            }
            o if (RH_PORT_STATUS..RH_PORT_STATUS + 4 * PORTS).contains(&o) => {
                self.write_port(((o - RH_PORT_STATUS) / 4) as usize, v);
            }
            _ => {
                if let Some(r) = self.regs.get_mut(i) {
                    *r = v;
                }
            }
        }
        self.update_irq(intc);
    }

    /// A write to a port's status: its commands (bit 0 clears the
    /// enable, 1 enables, 2 suspends, 3 resumes, 4 resets, done at once),
    /// its change bits written 1 to clear. Without a device, enabling or
    /// resetting reports the connection's change instead.
    fn write_port(&mut self, k: usize, v: u32) {
        let p = &mut self.hub.ports[k];
        let before = p.status & CHANGES;
        p.status &= !(v & CHANGES);
        let connected = p.status & CCS != 0;
        if v & 1 != 0 {
            p.status &= !(PES | PSS);
        }
        if v & (1 << 1 | 1 << 4) != 0 {
            if connected {
                p.status |= PES;
                if v & (1 << 4) != 0 {
                    p.status = (p.status & !PSS) | PRSC;
                    if let Some(d) = &mut p.device {
                        d.reset();
                    }
                }
            } else {
                p.status |= CSC;
            }
        }
        if v & (1 << 2) != 0 && connected {
            p.status |= PSS;
        }
        if v & (1 << 3) != 0 && p.status & PSS != 0 {
            p.status = (p.status & !PSS) | PSSC;
        }
        if p.status & CHANGES & !before != 0 {
            self.regs[(INTERRUPT_STATUS / 4) as usize] |= RHSC;
        }
    }

    /// The cycles that may pass (`advance`) with no frame started.
    pub fn quiet(&self) -> u64 {
        if self.reg(CONTROL) & HCFS != OPERATIONAL {
            u64::MAX
        } else {
            (FRAME_CYCLES - 1).saturating_sub(self.cycles)
        }
    }

    /// Advances `cycles` IOP cycles: frames go by while operational, each
    /// written to the HCCA (`ram`, the IOP's), its lists walked, raising
    /// SF. Without its DMA (`dma`, DPCR2's bit 27) it reaches no memory:
    /// the BIOS's DMACMAN turns that off each time the IOP starts, and the
    /// USB driver on. A program that starts another leaves the controller
    /// running, its lists where the next one's kernel goes.
    pub fn advance(&mut self, cycles: u64, dma: bool, ram: &mut [u8], intc: &mut Intc) {
        if self.reg(CONTROL) & HCFS != OPERATIONAL {
            return;
        }
        self.cycles += cycles;
        while self.cycles >= FRAME_CYCLES {
            self.cycles -= FRAME_CYCLES;
            let n = (self.reg(FM_NUMBER) + 1) & 0xFFFF;
            self.regs[(FM_NUMBER / 4) as usize] = n;
            if dma {
                // The HCCA's frame number (and its pad, zero), at 0x80.
                let hcca = self.reg(HCCA);
                self.store(ram, hcca + 0x80, n);
                self.frame(ram, n);
            }
            let mut status = SF;
            if n & 0x7FFF == 0 {
                status |= FNO;
            }
            self.regs[(INTERRUPT_STATUS / 4) as usize] |= status;
        }
        self.update_irq(intc);
    }

    /// A frame's lists: the periodic ones (the HCCA's table's entry for
    /// frame `n`), then all of the control and bulk lists' work; then the
    /// done queue written back when its delay is up.
    fn frame(&mut self, ram: &mut [u8], n: u32) {
        let control = self.reg(CONTROL);
        if control & PLE != 0 {
            let mut ed = load(ram, self.reg(HCCA) + 4 * (n & 31));
            for _ in 0..WALK {
                if ed & !0xF == 0 {
                    break;
                }
                self.endpoint(ram, ed & !0xF, n, control & IE != 0, false);
                ed = load(ram, (ed & !0xF) + 12);
            }
        }
        for (enable, head, filled) in [(CLE, CONTROL_HEAD, CLF), (BLE, BULK_HEAD, BLF)] {
            if control & enable == 0 {
                continue;
            }
            let mut ed = self.reg(head);
            for _ in 0..WALK {
                if ed & !0xF == 0 {
                    break;
                }
                self.endpoint(ram, ed & !0xF, n, false, true);
                ed = load(ram, (ed & !0xF) + 12);
            }
            self.regs[(COMMAND_STATUS / 4) as usize] &= !filled;
        }
        // Bit 0 of the written head: other interrupts pending too.
        let others = self.reg(INTERRUPT_STATUS) & self.reg(INTERRUPT_ENABLE) & !MIE != 0;
        let hub = &mut self.hub;
        if hub.done != 0 && hub.delay == 0 && self.regs[(INTERRUPT_STATUS / 4) as usize] & WDH == 0 {
            let head = hub.done | u32::from(others);
            hub.done = 0;
            hub.delay = 7;
            let hcca = self.reg(HCCA);
            self.store(ram, hcca + 0x84, head);
            self.regs[(INTERRUPT_STATUS / 4) as usize] |= WDH;
            self.counts[3] += 1;
        } else if hub.delay != 7 && hub.delay != 0 {
            hub.delay -= 1;
        }
    }

    /// An endpoint descriptor at `ed`: its transfer descriptors done with
    /// its device, while they go through (all of them on the control and
    /// bulk lists, `all`, one a frame otherwise; isochronous ones only if
    /// `iso`).
    fn endpoint(&mut self, ram: &mut [u8], ed: u32, n: u32, iso: bool, all: bool) {
        let d0 = load(ram, ed);
        // Skipped.
        if d0 & (1 << 14) != 0 {
            return;
        }
        for _ in 0..WALK {
            let head = load(ram, ed + 8);
            let tail = load(ram, ed + 4) & !0xF;
            // Halted, or nothing queued.
            if head & 1 != 0 || head & !0xF == tail {
                return;
            }
            if d0 & (1 << 15) != 0 {
                if iso {
                    self.isochronous(ram, ed, d0, head & !0x1F, n);
                }
                return;
            }
            if !self.general(ram, ed, d0, head & !0xF) || !all {
                return;
            }
        }
    }

    /// The device at the address an endpoint descriptor names, on an
    /// enabled port.
    fn device(&mut self, d0: u32) -> Option<&mut Device> {
        let address = (d0 & 0x7F) as u8;
        self.hub
            .ports
            .iter_mut()
            .filter(|p| p.status & PES != 0)
            .find_map(|p| p.device.as_mut().filter(|d| d.address() == address))
    }

    /// A general transfer descriptor at `td` (SETUP, OUT or IN, its
    /// buffer at once): retired, or left for later (the device NAKed);
    /// true when retired without halting the endpoint.
    fn general(&mut self, ram: &mut [u8], ed: u32, d0: u32, td: u32) -> bool {
        let t0 = load(ram, td);
        let (cbp, next, be) = (load(ram, td + 4), load(ram, td + 8), load(ram, td + 12));
        let endpoint = ((d0 >> 7) & 0xF) as u8;
        let direction = match (d0 >> 11) & 3 {
            d @ (1 | 2) => d,
            _ => (t0 >> 19) & 3,
        };
        let len = if cbp == 0 { 0 } else { span(cbp, be) };
        let mut received = Vec::new();
        let reply = self.device(d0).map(|dev| match direction {
            0 => {
                let mut setup = [0u8; 8];
                for (k, b) in setup.iter_mut().enumerate().take(len) {
                    *b = ram[byte_at(cbp, be, k) as usize & (ram.len() - 1)];
                }
                dev.setup(setup)
            }
            1 => {
                let data: Vec<u8> = (0..len)
                    .map(|k| ram[byte_at(cbp, be, k) as usize & (ram.len() - 1)])
                    .collect();
                dev.output(endpoint, &data)
            }
            _ => {
                received = vec![0u8; len];
                let reply = dev.input(endpoint, &mut received);
                received.truncate(if let Reply::Data(got) = reply { got.min(len) } else { 0 });
                reply
            }
        });
        for (k, &b) in received.iter().enumerate() {
            ram[byte_at(cbp, be, k) as usize & (ram.len() - 1)] = b;
        }
        if !received.is_empty() {
            self.wrote(cbp as usize & (ram.len() - 1), received.len());
        }
        let head = load(ram, ed + 8);
        let mut toggle = if t0 & (1 << 25) != 0 {
            (t0 >> 24) & 1
        } else {
            (head >> 1) & 1
        };
        let (code, cbp_after, halt) = match reply {
            Some(Reply::Nak) => {
                self.counts[4] += 1;
                return false;
            }
            None => (NOT_RESPONDING, cbp, true),
            Some(Reply::Stall) => (STALL, cbp, true),
            Some(Reply::Data(got)) => {
                let got = if direction == 0 { len } else { got.min(len) };
                let mps = ((d0 >> 16) & 0x7FF).max(1) as usize;
                toggle ^= (got.div_ceil(mps).max(1) & 1) as u32;
                let after = if got == len { 0 } else { byte_at(cbp, be, got) };
                if got < len && direction == 2 && t0 & (1 << 18) == 0 {
                    (DATA_UNDERRUN, after, true)
                } else {
                    (NO_ERROR, after, false)
                }
            }
        };
        self.counts[0] += 1;
        let t0 = (t0 & !(0xFF << 24)) | code << 28 | (2 | toggle) << 24;
        self.store(ram, td, t0);
        self.store(ram, td + 4, cbp_after);
        self.retire(ram, td, t0);
        self.store(ram, ed + 8, (next & !0xF) | toggle << 1 | u32::from(halt));
        !halt
    }

    /// An isochronous transfer descriptor at `td`: its packet for frame
    /// `n` (none before its first frame), retired after its last.
    fn isochronous(&mut self, ram: &mut [u8], ed: u32, d0: u32, td: u32, n: u32) {
        let t0 = load(ram, td);
        let (bp0, next, be) = (load(ram, td + 4) & !0xFFF, load(ram, td + 8), load(ram, td + 12));
        let last = (t0 >> 24) & 7;
        let relative = (n as u16).wrapping_sub(t0 as u16) as i16;
        if relative < 0 {
            return;
        }
        let r = relative as u32;
        let code = if r > last {
            DATA_OVERRUN
        } else {
            let psw = |k: u32| (load(ram, td + 16 + 2 * (k & !1)) >> (16 * (k & 1))) & 0xFFFF;
            let address = |o: u32| if o & 0x1000 == 0 { bp0 } else { be & !0xFFF } | (o & 0xFFF);
            let start = address(psw(r));
            let end = if r == last {
                be
            } else {
                address(psw(r + 1)).wrapping_sub(1)
            };
            let len = if end.wrapping_add(1) == start {
                0
            } else {
                span(start, end)
            };
            let endpoint = ((d0 >> 7) & 0xF) as u8;
            let size = if (d0 >> 11) & 3 == 2 {
                let mut buf = vec![0u8; len];
                let got = self.device(d0).map(|d| d.stream(endpoint, &mut buf));
                let got = got.unwrap_or(0).min(len);
                for (k, &b) in buf[..got].iter().enumerate() {
                    let at = byte_at(start, end, k) as usize & (ram.len() - 1);
                    ram[at] = b;
                }
                if got > 0 {
                    self.wrote(start as usize & (ram.len() - 1), got);
                }
                got as u32
            } else {
                0
            };
            self.counts[1] += 1;
            let word = td + 16 + 2 * (r & !1);
            let shift = 16 * (r & 1);
            let w = (load(ram, word) & !(0xFFFF << shift)) | (size & 0x7FF) << shift;
            self.store(ram, word, w);
            if r < last {
                return;
            }
            NO_ERROR
        };
        self.counts[2] += 1;
        let t0 = (t0 & !(0xF << 28)) | code << 28;
        self.store(ram, td, t0);
        self.retire(ram, td, t0);
        let head = load(ram, ed + 8);
        self.store(ram, ed + 8, (next & !0xF) | (head & 3));
    }

    /// Puts a transfer descriptor on the done queue, and brings its
    /// interrupt's delay nearer (bits 21 to 23 of its first word).
    fn retire(&mut self, ram: &mut [u8], td: u32, t0: u32) {
        let done = self.hub.done;
        self.store(ram, td + 8, done);
        self.hub.done = td;
        let delay = ((t0 >> 21) & 7) as u8;
        if delay != 7 {
            self.hub.delay = self.hub.delay.min(delay);
        }
    }

    /// A word written to the IOP's memory.
    fn store(&mut self, ram: &mut [u8], at: u32, v: u32) {
        let i = at as usize & (ram.len() - 1) & !3;
        ram[i..i + 4].copy_from_slice(&v.to_le_bytes());
        self.wrote(i, 4);
    }

    fn wrote(&mut self, at: usize, len: usize) {
        if self.written.len() < 1024 {
            self.written.push((at, len));
        }
    }

    /// Raises the interrupt when an enabled cause is pending.
    fn update_irq(&mut self, intc: &mut Intc) {
        let enable = self.reg(INTERRUPT_ENABLE);
        let pending = enable & MIE != 0 && self.reg(INTERRUPT_STATUS) & enable & !MIE != 0;
        if pending && !self.raised {
            intc.raise(IRQ);
        }
        self.raised = pending;
    }

    fn note(&mut self, write: bool, offset: u32, v: u32) {
        if self.log.len() < 256 {
            self.log.push((write, offset, v));
        }
    }
}

/// A word of the IOP's memory.
fn load(ram: &[u8], at: u32) -> u32 {
    let i = at as usize & (ram.len() - 1) & !3;
    u32::from_le_bytes(ram[i..i + 4].try_into().expect("4 bytes"))
}

/// The bytes from `start` to `end` (included), which may cross into
/// `end`'s page.
fn span(start: u32, end: u32) -> usize {
    if (start ^ end) & !0xFFF == 0 {
        (end.wrapping_sub(start).wrapping_add(1) & 0x1FFF) as usize
    } else {
        (0x1000 - (start & 0xFFF) + (end & 0xFFF) + 1) as usize
    }
}

/// The address of byte `k` of the buffer from `start` to `end`.
fn byte_at(start: u32, end: u32, k: usize) -> u32 {
    let offset = (start & 0xFFF) + k as u32;
    if offset < 0x1000 {
        start + k as u32
    } else {
        (end & !0xFFF) + (offset - 0x1000)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reset_ends_at_once_and_frames_count() {
        let mut intc = Intc::default();
        let mut ram = vec![0u8; 0x20_0000];
        let mut o = Ohci::default();
        o.write(COMMAND_STATUS, 1, &mut intc);
        assert_eq!(o.read(COMMAND_STATUS) & 1, 0);
        assert_eq!(o.read(CONTROL) & HCFS, SUSPEND);
        o.write(HCCA, 0x1_0000, &mut intc);
        o.write(INTERRUPT_ENABLE, MIE | SF, &mut intc);
        // Suspended: no frames.
        o.advance(10 * FRAME_CYCLES, true, &mut ram, &mut intc);
        assert_eq!(o.read(FM_NUMBER), 0);
        o.write(CONTROL, OPERATIONAL, &mut intc);
        o.advance(3 * FRAME_CYCLES + 5, true, &mut ram, &mut intc);
        assert_eq!(o.read(FM_NUMBER), 3);
        assert_eq!(&ram[0x1_0080..0x1_0084], &[3, 0, 0, 0]);
        assert_ne!(intc.stat & (1 << IRQ), 0);
        // Acknowledged: the line falls, and rises with the next frame.
        intc.stat = 0;
        o.write(INTERRUPT_STATUS, SF, &mut intc);
        o.advance(FRAME_CYCLES, true, &mut ram, &mut intc);
        assert_ne!(intc.stat & (1 << IRQ), 0);
    }

    /// Without its DMA (another program started, the IOP's kernel anew):
    /// frames still count, no memory is written.
    #[test]
    fn without_its_dma_it_writes_no_memory() {
        let mut intc = Intc::default();
        let mut ram = vec![0xA5u8; 0x20_0000];
        let mut o = Ohci::default();
        o.write(HCCA, 0x5200, &mut intc);
        o.write(CONTROL_HEAD, 0x5280, &mut intc);
        o.write(CONTROL, OPERATIONAL | PLE | CLE | BLE, &mut intc);
        o.advance(5 * FRAME_CYCLES, false, &mut ram, &mut intc);
        assert_eq!(o.read(FM_NUMBER), 5);
        assert!(ram.iter().all(|&b| b == 0xA5));
        o.advance(FRAME_CYCLES, true, &mut ram, &mut intc);
        assert_eq!(&ram[0x5280..0x5284], &[6, 0, 0, 0]);
    }

    fn put(ram: &mut [u8], at: u32, words: &[u32]) {
        for (k, w) in words.iter().enumerate() {
            let i = at as usize + 4 * k;
            ram[i..i + 4].copy_from_slice(&w.to_le_bytes());
        }
    }

    /// A controller running, the microphones plugged in, reset and
    /// enabled at address 0.
    fn running() -> (Ohci, Intc, Vec<u8>) {
        let mut intc = Intc::default();
        let ram = vec![0u8; 0x20_0000];
        let mut o = Ohci::default();
        o.plug(0, Some(Device::Microphones(Box::default())));
        o.write(HCCA, 0x1_0000, &mut intc);
        assert_eq!(o.read(RH_PORT_STATUS) & (CCS | CSC), CCS | CSC);
        o.write(RH_PORT_STATUS, CSC | 1 << 4, &mut intc);
        assert_eq!(o.read(RH_PORT_STATUS) & (PES | PRSC | CSC), PES | PRSC);
        o.write(INTERRUPT_ENABLE, MIE | WDH, &mut intc);
        o.write(CONTROL, OPERATIONAL | CLE | PLE | IE, &mut intc);
        (o, intc, ram)
    }

    #[test]
    fn a_control_transfer_reads_the_device_descriptor() {
        let (mut o, mut intc, mut ram) = running();
        // GET_DESCRIPTOR (device, 18 bytes) at 0x3000; the reply at 0x3100.
        ram[0x3000..0x3008].copy_from_slice(&[0x80, 6, 0, 1, 0, 0, 18, 0]);
        // SETUP, IN (rounding allowed, 64 bytes), OUT status; tail 0x2030.
        put(&mut ram, 0x2000, &[0b10 << 24 | 7 << 21, 0x3000, 0x2010, 0x3007]);
        put(
            &mut ram,
            0x2010,
            &[1 << 18 | 2 << 19 | 0b11 << 24 | 7 << 21, 0x3100, 0x2020, 0x313F],
        );
        put(&mut ram, 0x2020, &[1 << 19 | 0b11 << 24, 0, 0x2030, 0]);
        // The endpoint: address 0, endpoint 0, direction from the TDs, 8
        // bytes a packet.
        put(&mut ram, 0x1000, &[8 << 16, 0x2030, 0x2000, 0]);
        o.write(CONTROL_HEAD, 0x1000, &mut intc);
        o.advance(2 * FRAME_CYCLES, true, &mut ram, &mut intc);
        assert_eq!(&ram[0x3108..0x310C], &[0x15, 0x14, 0, 0]);
        // All three done, last first, the endpoint empty and not halted.
        assert_eq!(load(&ram, 0x1008), 0x2030);
        assert_eq!(load(&ram, 0x1_0084) & !1, 0x2020);
        assert_eq!(load(&ram, 0x2028), 0x2010);
        assert_eq!(load(&ram, 0x2018), 0x2000);
        // The IN short of its 64 bytes: no error, the buffer's rest left.
        assert_eq!(load(&ram, 0x2010) >> 28, NO_ERROR);
        assert_eq!(load(&ram, 0x2014), 0x3112);
        assert_ne!(o.read(INTERRUPT_STATUS) & WDH, 0);
        assert_ne!(intc.stat & (1 << IRQ), 0);
    }

    #[test]
    fn isochronous_packets_a_frame_each() {
        let (mut o, mut intc, mut ram) = running();
        let mic = o.microphones().unwrap();
        mic.tone = Some(1000.0);
        for setup in [[0, 9, 1, 0, 0, 0, 0, 0], [1, 11, 1, 0, 1, 0, 0, 0]] {
            mic.setup(setup);
            mic.input(0, &mut []);
        }
        // Endpoint 1 IN, isochronous, 100 bytes; two packets of 100 bytes
        // from 0x4000, starting with frame 2.
        let base = 0xE000u32 | 0b111 << 13;
        put(
            &mut ram,
            0x5000,
            &[2 | 1 << 24, 0x4000, 0x5020, 0x40C7, base | (base + 100) << 16, 0, 0, 0],
        );
        put(
            &mut ram,
            0x1000,
            &[1 << 7 | 2 << 11 | 1 << 15 | 100 << 16, 0x5020, 0x5000, 0],
        );
        for k in 0..32 {
            put(&mut ram, 0x1_0000 + 4 * k, &[0x1000]);
        }
        o.advance(FRAME_CYCLES, true, &mut ram, &mut intc);
        // Frame 1: too early.
        assert_eq!(load(&ram, 0x5010) & 0xFFFF, base);
        o.advance(2 * FRAME_CYCLES, true, &mut ram, &mut intc);
        // 48 samples a millisecond, mono.
        assert_eq!(load(&ram, 0x5010), 96 | 96 << 16);
        assert_eq!(load(&ram, 0x1008) & !0xF, 0x5020);
        assert_eq!(load(&ram, 0x5000) >> 28, NO_ERROR);
        let samples: Vec<i16> = ram[0x4000..0x4000 + 96]
            .chunks(2)
            .map(|b| i16::from_le_bytes([b[0], b[1]]))
            .collect();
        assert!(samples.iter().any(|&s| s > 4000) && samples.iter().any(|&s| s < -4000));
    }

    #[test]
    fn two_empty_powered_ports() {
        let mut o = Ohci::default();
        assert_eq!(o.read(RH_DESCRIPTOR_A) & 0xFF, 2);
        assert_eq!(o.read(RH_PORT_STATUS), PPS);
        assert_eq!(o.read(RH_PORT_STATUS + 4), PPS);
    }
}
