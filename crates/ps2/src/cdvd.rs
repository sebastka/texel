//! The CD/DVD drive's controller (CDVD), at 0x1F402000 on the IOP: "N"
//! commands drive the disc (seek, read: the sectors go to IOP DMA channel
//! 3), "S" commands ask the MechaCon (the drive's microcontroller) about
//! itself and the clock. N commands take the time the drive would, and
//! raise the CDVD interrupt when done.
//!
//! Register and command facts are from ps2tek (psi-rockin.github.io/ps2tek).

use std::collections::VecDeque;

use texel_disc::{DATA_SECTOR_SIZE, Disc, FileReader, RAW_SECTOR_SIZE};

/// INTR_STAT when an N command ends, of any kind. Bit 0 is the end itself,
/// not only a read's: with it the BIOS's CDVDMAN gives a game's callback the
/// command's reason, and it takes bit 1 alone for the power button. Both are
/// set, as they always were for reads.
const INTR_COMMAND_END: u8 = 0x03;
/// N command status: ready for a command, busy with one.
const N_READY: u8 = 0x40;
const N_BUSY: u8 = 0x80;
/// S status: no result to read.
const S_RESULT_EMPTY: u8 = 0x40;

/// Drive status (1F40200Ah): its bits are tray open, spinning, reading,
/// paused, seeking.
mod drive {
    pub const STOPPED: u8 = 0x00;
    pub const READING: u8 = 0x06;
    pub const PAUSED: u8 = 0x0A;
    pub const SEEKING: u8 = 0x12;
}

/// The IOP's clock, and the drive's sectors per second at 1x, at the
/// outer edge: CD and DVD.
const IOP_CLOCK: u64 = 36_864_000;
const CD_SECTORS_PER_SECOND: u64 = 75;
const DVD_SECTORS_PER_SECOND: u64 = 675;
/// The spindle's rotations per minute at 1x, at the centre (PCSX2's
/// figures), CD and DVD.
const CD_RPM: u64 = 497;
const DVD_RPM: u64 = 1515;
/// The sectors the drive reads ahead into its buffer.
const READ_AHEAD: u32 = 16;

/// IOP cycles in `ms` milliseconds.
const fn ms(ms: u64) -> u64 {
    IOP_CLOCK / 1000 * ms
}

/// A disc's image, read through its files.
pub type Medium = Disc<Box<dyn FileReader>>;

/// What is in the drive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiscKind {
    /// A PlayStation 2 CD.
    Cd,
    /// A PlayStation 2 DVD.
    Dvd,
}

impl DiscKind {
    /// The disc type register's value.
    fn code(self) -> u8 {
        match self {
            Self::Cd => 0x12,
            Self::Dvd => 0x14,
        }
    }
}

/// The disc in the drive.
pub struct Inserted {
    pub medium: Medium,
    pub kind: DiscKind,
    /// A dual-layer DVD: where its second layer starts, as the drive's
    /// table of contents gives it (see `layer_break`).
    pub layer1: Option<u32>,
}

impl Inserted {
    pub fn new(mut medium: Medium, kind: DiscKind) -> Self {
        let layer1 = if kind == DiscKind::Dvd {
            layer_break(&mut medium)
        } else {
            None
        };
        Self { medium, kind, layer1 }
    }
}

/// A dual-layer DVD's second layer (its images hold both layers in a row):
/// the sector its volume descriptor is in, which is where the first
/// layer's volume ends. The drive's table of contents puts the second
/// layer's start there (the first layer's last sector after it), and
/// CDVDMAN asks for its sectors 16 before what it computes from that: its
/// volume's first sector is 16 before its descriptor, as on any disc.
fn layer_break(medium: &mut Medium) -> Option<u32> {
    let mut pvd = [0u8; DATA_SECTOR_SIZE];
    medium.read_data(16, &mut pvd).ok()?;
    if &pvd[1..6] != b"CD001" {
        return None;
    }
    let size = u32::from_le_bytes([pvd[80], pvd[81], pvd[82], pvd[83]]);
    if size <= 16 || size >= medium.layout.lead_out() {
        return None;
    }
    medium.read_data(size, &mut pvd).ok()?;
    (pvd[0] == 1 && &pvd[1..6] == b"CD001").then_some(size)
}

impl std::fmt::Debug for Inserted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?} disc of {} sectors", self.kind, self.medium.layout.lead_out())
    }
}

/// A read under way: from `lsn`, `left` sectors, of `block` bytes each
/// (2064: DVD blocks, with their header), the next one in `wait` cycles.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
struct Read {
    lsn: u32,
    left: u32,
    block: usize,
    wait: u64,
}

/// The console's region, as the drive's EEPROM records it: the zone (bit
/// number: Japan 0, USA 1, Europe 2, Oceania 3, Asia 4, Russia 5, China 6,
/// Mexico 7), and the region parameters (code, language, and so on).
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct ConsoleRegion {
    pub zone: u8,
    pub params: [u8; 8],
}

impl ConsoleRegion {
    /// The defaults of a console of the BIOS's region, from its ROMVER letter.
    pub fn for_bios(region: crate::bios::Region) -> Self {
        use crate::bios::Region;
        let (zone, params): (u8, &[u8; 7]) = match region {
            Region::Japan => (0, b"JJjpnJJ"),
            Region::NorthAmerica => (1, b"AAengAU"),
            Region::Europe => (2, b"EEengEE"),
            Region::Asia => (4, b"HHengJA"),
            Region::China => (6, b"CCschJC"),
            // Development BIOSes and the like: as an American console.
            Region::Unknown => (1, b"AAengAU"),
        };
        let mut p = [0u8; 8];
        p[..7].copy_from_slice(params);
        Self { zone, params: p }
    }
}

impl Default for ConsoleRegion {
    fn default() -> Self {
        Self::for_bios(crate::bios::Region::Unknown)
    }
}

/// The EEPROM's layout, for BIOS 1.70 and later: offsets of what it holds.
mod nvm {
    pub const SIZE: usize = 1024;
    pub const CONFIG0: usize = 0x270;
    pub const CONFIG1: usize = 0x2B0;
    pub const CONFIG2: usize = 0x200;
    pub const ILINK_ID: usize = 0x1E0;
    pub const MODEL_NUMBER: usize = 0x1B0;
    pub const REGION_PARAMS: usize = 0x180;
    pub const MAC: usize = 0x198;
}

/// The S commands' result sizes, in bytes (status included), from PCSX2's
/// command table; the commands not listed answer one status byte.
fn result_size(cmd: u8) -> usize {
    match cmd {
        0x02 => 11,
        0x08 | 0x91 => 8,
        0x0A | 0x20 => 3,
        0x12 | 0x17 | 0x37 | 0x45 => 9,
        0x1E => 5,
        0x22 => 10,
        0x27 => 13,
        0x32 => 2,
        0x36 => 15,
        0x41 => 16,
        0xEF => 3,
        0xFD => 6,
        _ => 1,
    }
}

/// Default language settings (the second config block's PS2 part), by
/// zone: English everywhere but in Japan and China.
fn language_defaults(zone: u8) -> [u8; 16] {
    let (a, b, last) = match zone {
        0 => (0x20, 0x20, 0x30),
        6 => (0x30, 0x2B, 0x4B),
        _ => (0x30, 0x21, 0x41),
    };
    let mut l = [0u8; 16];
    l[0] = a;
    l[1] = b;
    l[5] = 0x70;
    l[15] = last;
    l
}

/// An entry of `Cdvd::read_log`: a command (or 0xFF, 0xFE, 0xFD, 0xFC for
/// the IOP's additions) and four values.
pub type ReadLogEntry = (u8, u32, u32, u32, u32);

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct Cdvd {
    pub region: ConsoleRegion,
    /// The disc in the drive, if any.
    #[serde(skip)]
    pub disc: Option<Inserted>,
    /// Drive status, and its sticky copy (the OR of the states since S
    /// command 05h).
    drive: u8,
    sticky: u8,
    /// The read position: the next sector a read gets.
    lsn: u32,
    /// The last read's spindle control (its tenth parameter byte, 0 for
    /// the fastest): CAV (bit 7) or CLV, and the speed (bits 0-2), until
    /// the next read.
    #[serde(skip)]
    pub(crate) spindle: u8,
    /// Read-ahead: the sectors from `lsn` on already in the drive's
    /// buffer, and the cycles until the next one is (None: not reading
    /// ahead). The drive goes on reading after a read until its buffer is
    /// full, as PCSX2 has it.
    #[serde(skip)]
    pub(crate) ahead: u32,
    #[serde(skip)]
    pub(crate) ahead_in: Option<u64>,
    /// One rotation of the disc, in cycles, as of the last seek: a change
    /// from CAV to CLV takes the time to change speed.
    #[serde(skip)]
    pub(crate) rotation: u64,
    /// An N command under way: cycles until it completes (reads complete
    /// when their last sector is read).
    busy: Option<u64>,
    read: Option<Read>,
    /// Error code of the last N command (0: none).
    error: u8,
    /// Blocks read, waiting for DMA channel 3.
    pub blocks: VecDeque<Vec<u8>>,
    /// Sectors read, for diagnostics.
    pub sectors_read: u64,
    /// The EEPROM: region, console IDs and the system configuration.
    pub nvm: Box<[u8]>,
    /// The open config block: (writing, block, blocks, index).
    config: (bool, u8, u8, u8),
    n_command: u8,
    n_params: Vec<u8>,
    intr_stat: u8,
    s_command: u8,
    s_params: Vec<u8>,
    s_result: VecDeque<u8>,
    /// The clock, as the RTC reports it: seconds since the start, from 1
    /// January 2000 (no date of the host: runs are reproducible).
    pub rtc_seconds: u64,
    /// S commands not emulated: command → count.
    #[serde(skip)]
    pub unknown_s: std::collections::BTreeMap<u16, u64>,
    /// Register accesses, for diagnostics: (write, register) → count.
    #[serde(skip)]
    pub accesses: std::collections::BTreeMap<(bool, u32), u64>,
    /// Where S commands are written from: IOP PC → count.
    #[serde(skip)]
    pub s_callers: std::collections::BTreeMap<u32, u64>,
    /// The last N and S commands issued, for diagnostics.
    #[serde(skip)]
    pub commands: VecDeque<(char, u8, Vec<u8>)>,
    /// Every N command, when on, for diagnostics: (command, first and second
    /// parameter words, sectors the read it replaced still had to read,
    /// blocks still waiting for DMA). The IOP adds each block DMA takes:
    /// (0xFF, address, bytes, BCR, blocks still waiting); and each SIF0
    /// tag: (0xFE, IOP tag, words, EE address, EE tag); and each SPU2 DMA:
    /// (0xFD, address, BCR, channel, auto-DMA | read << 1).
    #[serde(skip)]
    pub read_log: Option<Vec<ReadLogEntry>>,
}

impl Default for Cdvd {
    fn default() -> Self {
        Self::new(ConsoleRegion::default())
    }
}

fn bcd(v: u64) -> u8 {
    (((v / 10) % 10) << 4 | (v % 10)) as u8
}

impl Cdvd {
    /// A drive with a fresh EEPROM, for a console of this region.
    pub fn new(region: ConsoleRegion) -> Self {
        let mut nvm = vec![0u8; nvm::SIZE].into_boxed_slice();
        nvm[nvm::REGION_PARAMS..nvm::REGION_PARAMS + 8].copy_from_slice(&region.params);
        nvm[nvm::ILINK_ID..nvm::ILINK_ID + 10]
            .copy_from_slice(&[0x00, 0xAC, 0xFF, 0xFF, 0xFF, 0xFF, 0xB9, 0x86, 0x00, 0x18]);
        nvm[nvm::CONFIG1 + 0x10..nvm::CONFIG1 + 0x20].copy_from_slice(&language_defaults(region.zone));
        Self {
            region,
            disc: None,
            drive: drive::STOPPED,
            sticky: drive::STOPPED,
            lsn: 0,
            spindle: 0,
            ahead: 0,
            ahead_in: None,
            rotation: 0,
            busy: None,
            read: None,
            error: 0,
            blocks: VecDeque::new(),
            sectors_read: 0,
            nvm,
            config: (false, 0, 0, 0),
            n_command: 0,
            n_params: Vec::new(),
            intr_stat: 0,
            s_command: 0,
            s_params: Vec::new(),
            s_result: VecDeque::new(),
            rtc_seconds: 0,
            unknown_s: std::collections::BTreeMap::new(),
            accesses: std::collections::BTreeMap::new(),
            s_callers: std::collections::BTreeMap::new(),
            commands: VecDeque::new(),
            read_log: None,
        }
    }

    /// The offset of config block `block`, 16-byte line `index`, if valid.
    fn config_line(&self) -> Option<usize> {
        let (_, block, blocks, index) = self.config;
        let (base, lines) = match block {
            0 => (nvm::CONFIG0, 4),
            1 => (nvm::CONFIG1, 2),
            2 => (nvm::CONFIG2, 7),
            _ => return None,
        };
        (index < blocks && index < lines).then_some(base + 16 * usize::from(index))
    }

    /// `reg`: the offset from 0x1F402000. Returns whether the IOP should
    /// get a CDVD interrupt (now: N commands raise it when they complete,
    /// from `advance`).
    pub fn write(&mut self, reg: u32, v: u8) -> bool {
        *self.accesses.entry((true, reg)).or_insert(0) += 1;
        match reg {
            0x04 => {
                self.log('N', v);
                self.n_command = v;
                self.n_command();
                self.n_params.clear();
            }
            0x05 => self.n_params.push(v),
            // BREAK: the N command under way stops, and what it had read
            // goes (the next read's DMA would get it first).
            0x07 => {
                if self.busy.take().is_some() {
                    self.read = None;
                    self.blocks.clear();
                    self.cancel_read_ahead();
                    self.drive = drive::PAUSED;
                    self.intr_stat |= INTR_COMMAND_END;
                    return true;
                }
            }
            // Interrupt reasons: written 1 to acknowledge.
            0x08 => self.intr_stat &= !v,
            0x16 => {
                self.log('S', v);
                self.s_command = v;
                self.s_command();
                self.s_params.clear();
            }
            0x17 => self.s_params.push(v),
            _ => {}
        }
        false
    }

    /// The drive's state, for diagnostics.
    pub fn state(&self) -> String {
        format!(
            "drive {:02X} sticky {:02X} lsn {} busy {:?} read {:?} error {} I_STAT {:02X} blocks waiting {} ahead {} in {:?}",
            self.drive,
            self.sticky,
            self.lsn,
            self.busy,
            self.read,
            self.error,
            self.intr_stat,
            self.blocks.len(),
            self.ahead,
            self.ahead_in
        )
    }

    fn log(&mut self, kind: char, cmd: u8) {
        if self.commands.len() == 512 {
            self.commands.pop_front();
        }
        let params = if kind == 'N' { &self.n_params } else { &self.s_params };
        self.commands.push_back((kind, cmd, params.clone()));
    }

    pub fn read(&mut self, reg: u32) -> u8 {
        *self.accesses.entry((false, reg)).or_insert(0) += 1;
        match reg {
            0x04 => self.n_command,
            0x05 => {
                if self.busy.is_some() {
                    N_BUSY
                } else {
                    N_READY
                }
            }
            0x06 => self.error,
            0x08 => self.intr_stat,
            0x0A => self.drive,
            0x0B => self.sticky,
            0x0F => self.disc.as_ref().map_or(0, |d| d.kind.code()),
            0x16 => self.s_command,
            0x17 => {
                if self.s_result.is_empty() {
                    S_RESULT_EMPTY
                } else {
                    0
                }
            }
            0x18 => self.s_result.pop_front().unwrap_or(0),
            _ => 0,
        }
    }

    /// Puts `disc` in the drive (`None`: empties it). The tray is not seen
    /// opening.
    pub fn insert(&mut self, disc: Option<Inserted>) {
        self.disc = disc;
        self.read = None;
        self.drive = drive::STOPPED;
        self.lsn = 0;
        self.cancel_read_ahead();
    }

    /// The disc's sectors (where its lead-out starts).
    fn end(&self) -> Option<u32> {
        self.disc.as_ref().map(|d| d.medium.layout.lead_out())
    }

    /// The buffer emptied, the drive no longer reading ahead.
    fn cancel_read_ahead(&mut self) {
        self.ahead = 0;
        self.ahead_in = None;
    }

    /// A state saved before the read-ahead (format 7 and older): a read
    /// under way gets its next sector when it was due.
    pub fn after_old_state(&mut self) {
        if let Some(r) = &mut self.read
            && r.left > 0
        {
            self.ahead_in = Some(r.wait.max(1));
            r.wait = 0;
        }
    }

    fn set_drive(&mut self, status: u8) {
        self.drive = status;
        self.sticky |= status;
    }

    /// A parameter word of the N command, little-endian, from byte `at`.
    fn n_word(&self, at: usize) -> u32 {
        u32::from_le_bytes(std::array::from_fn(|k| self.n_params.get(at + k).copied().unwrap_or(0)))
    }

    fn dvd(&self) -> bool {
        matches!(self.disc.as_ref().map(|d| d.kind), Some(DiscKind::Dvd))
    }

    /// The spindle control in force: CAV or not, and the speed (1x, 2x...).
    fn speed(&self) -> (bool, u64) {
        let dvd = self.dvd();
        let spindle = match self.spindle {
            s if s & 0x3F != 0 => s,
            s => s & 0x80 | if dvd { 3 } else { 5 },
        };
        let speed = match (spindle & 7, dvd) {
            (1, _) => 1,
            (2, _) => 2,
            (4, false) => 12,
            (5, false) => 24,
            (_, true) => 4,
            _ => 24,
        };
        (spindle & 0x80 != 0, speed)
    }

    /// How far out `lsn` is, in sectors, of how many (each layer of a DVD
    /// starts at the centre).
    fn radius(&self, lsn: u32) -> (u64, u64) {
        let (sectors, start) = match self.disc.as_ref().and_then(|d| d.layer1) {
            Some(layer1) if self.dvd() && lsn >= layer1 => (2_298_496, layer1),
            _ if self.dvd() => (2_298_496, 0),
            _ => (360_000, 0),
        };
        (u64::from(lsn.saturating_sub(start)).min(sectors), sectors)
    }

    /// IOP cycles to read the sector at `lsn`, at the speed the last read
    /// asked for (`spindle`). As PCSX2 models the drive: at a constant
    /// angular velocity, 40% of the speed at the centre to all of it at
    /// the edge; at a constant linear velocity, at most 1.6x on DVDs and
    /// 10.3x on CDs.
    fn sector_time(&self, lsn: u32) -> u64 {
        let (cav, speed) = self.speed();
        let per_second = if self.dvd() {
            DVD_SECTORS_PER_SECOND
        } else {
            CD_SECTORS_PER_SECOND
        };
        if cav {
            let (out, sectors) = self.radius(lsn);
            let permille = 400 + 600 * out / sectors;
            IOP_CLOCK * 1000 / (per_second * speed * permille)
        } else {
            let tenths = (speed * 10).min(if self.dvd() { 16 } else { 103 });
            IOP_CLOCK * 10 / (per_second * tenths)
        }
    }

    /// IOP cycles a rotation of the disc takes at `lsn` (PCSX2's model): at
    /// a constant angular velocity, the speed's; at a constant linear
    /// one, faster at the centre (1.4 times) than at the edge (0.8).
    fn rotation_time(&self, lsn: u32) -> u64 {
        let (cav, speed) = self.speed();
        let rpm = if self.dvd() { DVD_RPM } else { CD_RPM };
        if cav {
            IOP_CLOCK * 60 / (rpm * speed)
        } else {
            let tenths = (speed * 10).min(if self.dvd() { 16 } else { 103 });
            let (out, sectors) = self.radius(lsn);
            let permille = 1400 - 600 * out / sectors;
            IOP_CLOCK * 60 * 10 * 1000 / (rpm * tenths * permille)
        }
    }

    /// IOP cycles DMA takes for a block of `block` bytes, after the drive
    /// has it.
    fn dma_time(block: usize) -> u64 {
        (block as u64 / 4) * 12
    }

    /// Moves to `lsn` for a read of `block`-byte blocks (`None`: a seek, a
    /// standby), as PCSX2's `cdvdStartSeek`: spinning up first if stopped;
    /// a seek, fast or full, if far, the read-ahead starting over there;
    /// else on from the sectors already read ahead (or just read), or half a rotation
    /// (on average) and a sector away. `to_clv`: the read changes from CAV
    /// to CLV, the spindle changing speed first. Returns the cycles until
    /// the read's first sector can go to DMA (or the seek is done).
    fn start_seek(&mut self, lsn: u32, block: Option<usize>, to_clv: bool) -> u64 {
        let old_rotation = self.rotation;
        self.rotation = self.rotation_time(lsn);
        let sector = self.sector_time(lsn);
        let dma = block.map_or(0, Self::dma_time);
        let mut change = 0;
        if self.drive != drive::STOPPED && to_clv && old_rotation > 0 {
            // About 333 ms for a full spin up: 0.055 ms per rpm.
            let rpm = |rotation: u64| IOP_CLOCK * 60 / rotation;
            let delta = rpm(self.rotation).abs_diff(rpm(old_rotation));
            change = IOP_CLOCK * 55 * delta / 1_000_000;
            self.cancel_read_ahead();
        }
        let delta = lsn.abs_diff(self.lsn);
        let (contiguous, fast) = if self.dvd() { (16, 14_764) } else { (8, 4_371) };
        if self.drive == drive::STOPPED {
            self.lsn = lsn;
            self.ahead = 0;
            self.ahead_in = Some(ms(333) + sector);
            return ms(333) + if block.is_some() { sector + dma } else { 0 };
        }
        if delta >= contiguous {
            let seek = change + if delta >= fast { ms(100) } else { ms(30) };
            self.lsn = lsn;
            self.ahead = 0;
            self.ahead_in = Some(seek);
            return seek + dma;
        }
        // Close by: on from the buffer, if it has the sector.
        let mut skip = delta;
        if block.is_some() {
            if delta == 0 && self.ahead > 0 {
                return change + dma;
            }
            if delta == 0
                && let Some(t) = self.ahead_in
            {
                return change + t + dma;
            }
            // As PCSX2 has it, by distance: a sector a little behind
            // counts as buffered too (the drive's buffer keeps the sectors
            // it has just read; Vice City reads back a sector or a few).
            if delta < self.ahead {
                self.ahead -= delta;
            } else {
                self.cancel_read_ahead();
            }
            skip = skip.max(1);
        }
        self.lsn = lsn;
        if skip > 0 && self.ahead == 0 || block.is_none() {
            // Not in the buffer: half a rotation on average to the
            // sector, then reading it.
            let latency = self.rotation / 2;
            self.cancel_read_ahead();
            self.ahead_in = Some(change + latency + sector);
            return change + latency + if block.is_some() { sector + dma } else { 0 };
        }
        // In the buffer: the drive reads on if it had stopped (full).
        let mut wait = change;
        if self.ahead_in.is_none() {
            wait += sector;
            self.ahead_in = Some(wait);
        }
        wait + dma
    }

    /// Starts N command `n_command` with `n_params`.
    fn n_command(&mut self) {
        let entry = (
            self.n_command,
            self.n_word(0),
            self.n_word(4),
            self.read.as_ref().map_or(0, |r| r.left),
            self.blocks.len() as u32,
        );
        if let Some(log) = &mut self.read_log {
            log.push(entry);
        }
        self.error = 0;
        self.read = None;
        let has_disc = self.disc.is_some();
        // Commands that need no disc take a moment.
        let mut wait = ms(1);
        match self.n_command {
            // Standby: to sector 0, spinning, paused.
            0x02 if has_disc => {
                wait = self.start_seek(0, None, false).max(64);
                self.set_drive(drive::SEEKING);
            }
            // Stop.
            0x03 => {
                wait = ms(166);
                self.lsn = 0;
                self.cancel_read_ahead();
                self.set_drive(drive::STOPPED);
            }
            // Pause: the buffer starts over.
            0x04 if has_disc => {
                self.ahead = 0;
                self.ahead_in = Some(self.sector_time(self.lsn));
                self.set_drive(drive::PAUSED);
            }
            // Seek.
            0x05 if has_disc => {
                let lsn = self.n_word(0);
                wait = self.start_seek(lsn, None, false).max(64);
                self.set_drive(drive::SEEKING);
            }
            // ReadCd: blocks of 2048 bytes (byte 10: 1, 2328; 2, 2340);
            // ReadDvd: of 2064 bytes.
            0x06 | 0x08 if has_disc => {
                let block = if self.n_command == 0x08 {
                    2064
                } else {
                    match self.n_params.get(10) {
                        Some(1) => 2328,
                        Some(2) => 2340,
                        _ => DATA_SECTOR_SIZE,
                    }
                };
                let lsn = self.n_word(0);
                let count = self.n_word(4);
                // From past the disc's end: refused (PCSX2's error 0x30
                // rather than 0x20, a bad sector: Silent Hill 2's trailer
                // fades out on it there), after a rotation.
                if self.end().is_some_and(|end| lsn >= end) {
                    self.error = 0x30;
                    self.busy = Some(self.rotation.max(64));
                    return;
                }
                let old = self.spindle;
                self.spindle = self.n_params.get(9).copied().unwrap_or(0);
                let to_clv = old & 0x80 != 0 && self.spindle & 0x80 == 0;
                let wait = self.start_seek(lsn, Some(block), to_clv);
                self.read = Some(Read {
                    lsn,
                    left: count,
                    block,
                    wait,
                });
                self.set_drive(drive::READING);
                self.busy = Some(u64::MAX);
                return;
            }
            // GetToc: one block, by DMA.
            0x09 if has_disc => {
                let toc = self.toc();
                self.blocks.push_back(toc);
            }
            // Reads and seeks without a disc fail.
            0x02 | 0x05 | 0x06 | 0x08 | 0x09 => self.error = 0x01,
            _ => {}
        }
        self.busy = Some(wait);
    }

    /// The table of contents GetToc gives: for a DVD, its layer's start
    /// and end; for a CD, its one data track.
    fn toc(&mut self) -> Vec<u8> {
        let Some(disc) = &self.disc else {
            return Vec::new();
        };
        let end = disc.medium.layout.lead_out();
        match disc.kind {
            DiscKind::Dvd => {
                let mut toc = vec![0u8; 2064];
                // Book type DVD-ROM, its data area from 0x30000 (sector
                // numbers + 0x30000): a single layer's to its end.
                toc[0] = 0x04;
                toc[1] = 0x02;
                toc[2] = 0xF2;
                toc[4] = 0x86;
                toc[5] = 0x72;
                toc[17] = 0x03;
                let last = match disc.layer1 {
                    // Two layers, opposite track paths (numbered on across
                    // both), the first one's last sector.
                    Some(layer1) => {
                        toc[14] = 0x30;
                        layer1 - 1
                    }
                    None => end - 1,
                } + 0x30000;
                toc[20..24].copy_from_slice(&last.to_be_bytes());
                toc
            }
            DiscKind::Cd => {
                let mut toc = vec![0u8; 1024];
                // First and last track numbers, the lead-out (BCD MSF).
                let lead_out = texel_disc::Msf::from_lba(end);
                toc[0] = 0x41;
                toc[2] = 0xA0;
                toc[7] = 0x01;
                toc[12] = 0x41;
                toc[14] = 0xA1;
                toc[19] = 0x01;
                toc[24] = 0x41;
                toc[26] = 0xA2;
                toc[27] = lead_out.m_bcd();
                toc[28] = lead_out.s_bcd();
                toc[29] = lead_out.f_bcd();
                toc
            }
        }
    }

    /// Block `lsn` of a read in blocks of `block` bytes.
    fn read_block(&mut self, lsn: u32, block: usize) -> Vec<u8> {
        let mut out = vec![0u8; block];
        let Some(disc) = &mut self.disc else {
            return out;
        };
        self.sectors_read += 1;
        let mut raw = [0u8; RAW_SECTOR_SIZE];
        let ok = match block {
            2064 => {
                // The layer (+ 0x20), the sector number + 0x30000 (big-
                // endian), then the data. CDVDMAN asks for the second
                // layer's sectors 16 before its start (see `layer_break`).
                let id = (lsn + 0x30000).to_be_bytes();
                out[0] = 0x20 | u8::from(disc.layer1.is_some_and(|l| lsn + 16 >= l));
                out[1..4].copy_from_slice(&id[1..4]);
                let mut data = [0u8; DATA_SECTOR_SIZE];
                let ok = disc.medium.read_data(lsn, &mut data).is_ok();
                out[12..12 + DATA_SECTOR_SIZE].copy_from_slice(&data);
                ok
            }
            DATA_SECTOR_SIZE => {
                let mut data = [0u8; DATA_SECTOR_SIZE];
                let ok = disc.medium.read_data(lsn, &mut data).is_ok();
                out.copy_from_slice(&data);
                ok
            }
            // 2328: past the header and subheader; 2340: past the sync.
            _ => {
                let ok = disc.medium.read_sector(lsn, &mut raw).is_ok();
                out.copy_from_slice(&raw[RAW_SECTOR_SIZE - block..]);
                ok
            }
        };
        if !ok {
            self.error = 0x01;
        }
        out
    }

    /// The cycles that may pass (`advance`) with nothing the IOP sees: none
    /// while reading.
    pub fn quiet(&self) -> u64 {
        match (self.read, self.busy) {
            (Some(_), _) => 0,
            (None, Some(wait)) => wait.saturating_sub(1),
            (None, None) => u64::MAX,
        }
    }

    /// Advances the N command under way by `cycles` IOP cycles; the blocks
    /// read go to `blocks`. Returns whether the IOP should get a CDVD
    /// interrupt.
    pub fn advance(&mut self, cycles: u64) -> bool {
        let mut left = cycles;
        loop {
            // The read's next sector, when the buffer has it and DMA is
            // done with the last.
            // A read reaching the disc's end stops there, with PCSX2's
            // error 0x32 (the outermost track reached): R-Type Final's
            // movies read on past the end of their file, the disc's last.
            if let Some(r) = self.read
                && r.left > 0
                && r.wait == 0
                && self.end().is_some_and(|end| r.lsn >= end)
            {
                self.read = None;
                self.busy = None;
                self.error = 0x32;
                self.set_drive(drive::PAUSED);
                self.cancel_read_ahead();
                self.intr_stat |= INTR_COMMAND_END;
                return true;
            }
            if let Some(r) = &mut self.read
                && r.left > 0
                && r.wait == 0
                && self.ahead > 0
            {
                let (lsn, size) = (r.lsn, r.block);
                r.lsn += 1;
                r.left -= 1;
                r.wait = Self::dma_time(size);
                let block = self.read_block(lsn, size);
                self.blocks.push_back(block);
                self.ahead -= 1;
                self.lsn = lsn + 1;
                if self.ahead_in.is_none() {
                    self.ahead_in = Some(self.sector_time(self.lsn + self.ahead));
                }
                continue;
            }
            if left == 0 {
                break;
            }
            // On to the next event: a sector read ahead, DMA done.
            let mut step = left;
            if let Some(t) = self.ahead_in {
                step = step.min(t);
            }
            if let Some(r) = &self.read
                && r.left > 0
                && r.wait > 0
            {
                step = step.min(r.wait);
            }
            left -= step;
            if let Some(r) = &mut self.read {
                r.wait = r.wait.saturating_sub(step);
            }
            if let Some(t) = self.ahead_in {
                if t > step {
                    self.ahead_in = Some(t - step);
                } else {
                    self.ahead += 1;
                    self.ahead_in = (self.ahead < READ_AHEAD).then(|| self.sector_time(self.lsn + self.ahead).max(1));
                }
            }
        }
        let Some(wait) = self.busy else {
            return false;
        };
        if let Some(r) = self.read {
            // The read ends once DMA has taken every block: the drive's
            // buffer cannot get ahead of it (a driver reading in chunks,
            // its DMA set up again after each, sees the end otherwise
            // before its data, and fails the read).
            if r.left > 0 || !self.blocks.is_empty() {
                self.read = Some(r);
                return false;
            }
            self.read = None;
            self.busy = None;
            self.set_drive(drive::PAUSED);
            self.intr_stat |= INTR_COMMAND_END;
            return true;
        }
        if wait > cycles {
            self.busy = Some(wait - cycles);
            return false;
        }
        self.busy = None;
        if self.drive == drive::SEEKING {
            self.set_drive(drive::PAUSED);
        }
        self.intr_stat |= INTR_COMMAND_END;
        true
    }

    fn s_command(&mut self) {
        self.s_result.clear();
        let p = |k: usize| self.s_params.get(k).copied().unwrap_or(0);
        let mut result = vec![0u8; result_size(self.s_command)];
        let known = match self.s_command {
            // Read and write an EEPROM word (bytes swapped).
            0x0A => {
                let at = (usize::from(p(0)) << 8 | usize::from(p(1))) * 2;
                if at + 1 < nvm::SIZE {
                    result[1] = self.nvm[at + 1];
                    result[2] = self.nvm[at];
                }
                true
            }
            0x0B => {
                let at = (usize::from(p(0)) << 8 | usize::from(p(1))) * 2;
                if at + 1 < nvm::SIZE {
                    self.nvm[at + 1] = p(2);
                    self.nvm[at] = p(3);
                }
                true
            }
            // The iLink ID, the model number ("SCPH-...", here none), the MAC.
            0x12 => {
                result[1..9].copy_from_slice(&self.nvm[nvm::ILINK_ID..nvm::ILINK_ID + 8]);
                true
            }
            0x17 => {
                result[1..9].copy_from_slice(&self.nvm[nvm::MODEL_NUMBER..nvm::MODEL_NUMBER + 8]);
                true
            }
            0x37 => {
                result[1..9].copy_from_slice(&self.nvm[nvm::MAC..nvm::MAC + 8]);
                true
            }
            // UpdateStickyFlags: the sticky status starts again from the
            // drive's.
            0x05 => {
                self.sticky = self.drive;
                true
            }
            // The system configuration: open, read and write 16-byte lines,
            // close.
            0x40 => {
                self.config = (p(0) != 0, p(1), p(2), 0);
                true
            }
            0x41 => {
                if self.config.0 {
                    result[0] = 0x80;
                } else if let Some(at) = self.config_line() {
                    result.copy_from_slice(&self.nvm[at..at + 16]);
                    self.config.3 += 1;
                }
                true
            }
            0x42 => {
                if self.config.0
                    && let Some(at) = self.config_line()
                {
                    let line: Vec<u8> = (0..16).map(p).collect();
                    self.nvm[at..at + 16].copy_from_slice(&line);
                    self.config.3 += 1;
                }
                true
            }
            0x43 => {
                self.config = (false, 0, 0, 0);
                true
            }
            _ => false,
        };
        if known {
            self.s_result.extend(result);
            return;
        }
        let result: Vec<u8> = match self.s_command {
            // Subcommands: 0x00, the MechaCon's version.
            0x03 => match self.s_params.first() {
                Some(0x00) => vec![0x03, 0x06, 0x02, 0x00],
                sub => {
                    *self
                        .unknown_s
                        .entry(0x0300 | u16::from(sub.copied().unwrap_or(0)))
                        .or_insert(0) += 1;
                    vec![0]
                }
            },
            // Read the RTC: status, then seconds to year, in BCD.
            0x08 => {
                let s = self.rtc_seconds;
                let days = s / 86_400;
                // A simple calendar from 2000-01-01: months of 30 days are
                // enough for a clock nobody sets.
                vec![
                    0,
                    bcd(s % 60),
                    bcd((s / 60) % 60),
                    bcd((s / 3600) % 24),
                    0,
                    bcd(days % 30 + 1),
                    bcd((days / 30) % 12 + 1),
                    bcd(days / 360),
                ]
            }
            // The region parameters: the zone as a bit, then the EEPROM's
            // eight bytes (15 bytes in all).
            0x36 => {
                result[1] = 1 << self.region.zone;
                result[3..11].copy_from_slice(&self.nvm[nvm::REGION_PARAMS..nvm::REGION_PARAMS + 8]);
                result
            }
            // Commands that only answer their status (and zeros): writing
            // the RTC, forbidding DVD playback, the wake-up time...
            other => {
                if !matches!(other, 0x09 | 0x15 | 0x16 | 0x1B | 0x1C | 0x22 | 0x24 | 0x29) {
                    *self.unknown_s.entry(u16::from(other)).or_insert(0) += 1;
                }
                result
            }
        };
        self.s_result.extend(result);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_speed_follows_the_spindle_byte() {
        // A CD (no disc: the CD's speeds), 75 sectors a second at 1x.
        let mut c = Cdvd::default();
        let time = |c: &mut Cdvd, spindle: u8, lsn: u32| {
            c.spindle = spindle;
            c.sector_time(lsn)
        };
        // Constant linear velocity: 2x anywhere; the fastest, 24x, is
        // held to 10.3x.
        assert_eq!(time(&mut c, 0x02, 0), IOP_CLOCK / 150);
        assert_eq!(time(&mut c, 0x02, 300_000), IOP_CLOCK / 150);
        assert_eq!(time(&mut c, 0x00, 0), IOP_CLOCK * 10 / (75 * 103));
        // Constant angular velocity at 24x: 40% of it at the centre, all
        // of it at the edge.
        assert_eq!(time(&mut c, 0x80, 0), IOP_CLOCK * 1000 / (75 * 24 * 400));
        assert_eq!(time(&mut c, 0x85, 360_000), IOP_CLOCK / (75 * 24));
    }

    #[test]
    fn mechacon_version_and_clock() {
        let mut c = Cdvd::default();
        c.write(0x17, 0x00);
        c.write(0x16, 0x03);
        assert_eq!(c.read(0x17), 0);
        let v: Vec<u8> = (0..4).map(|_| c.read(0x18)).collect();
        assert_eq!(v, [3, 6, 2, 0]);
        assert_eq!(c.read(0x17), S_RESULT_EMPTY);
        c.rtc_seconds = 3600 + 61;
        c.write(0x16, 0x08);
        let v: Vec<u8> = (0..8).map(|_| c.read(0x18)).collect();
        assert_eq!(v, [0, 0x01, 0x01, 0x01, 0, 0x01, 0x01, 0x00]);
    }

    #[test]
    fn region_parameters() {
        let mut c = Cdvd::new(ConsoleRegion::for_bios(crate::bios::Region::Europe));
        c.write(0x16, 0x36);
        let v: Vec<u8> = (0..15).map(|_| c.read(0x18)).collect();
        assert_eq!(&v[..3], [0, 4, 0]);
        assert_eq!(&v[3..10], b"EEengEE");
        assert_eq!(c.read(0x17), S_RESULT_EMPTY);
    }

    #[test]
    fn config_and_eeprom() {
        let mut c = Cdvd::new(ConsoleRegion::for_bios(crate::bios::Region::Europe));
        let s = |c: &mut Cdvd, cmd: u8, params: &[u8], n: usize| -> Vec<u8> {
            for &b in params {
                c.write(0x17, b);
            }
            c.write(0x16, cmd);
            (0..n).map(|_| c.read(0x18)).collect()
        };
        // Config block 1, line 1: the language defaults.
        s(&mut c, 0x40, &[0, 1, 2], 1);
        s(&mut c, 0x41, &[], 16);
        let line = s(&mut c, 0x41, &[], 16);
        assert_eq!(line[..2], [0x30, 0x21]);
        s(&mut c, 0x43, &[], 1);
        // Write a word, read it back.
        s(&mut c, 0x0B, &[0, 4, 0x12, 0x34], 1);
        assert_eq!(s(&mut c, 0x0A, &[0, 4], 3), [0, 0x12, 0x34]);
        // Commands answer as many bytes as expected.
        assert_eq!(s(&mut c, 0x22, &[], 10), [0; 10]);
        assert_eq!(c.read(0x17), S_RESULT_EMPTY);
    }

    #[test]
    fn n_commands_complete_with_an_interrupt() {
        let mut c = Cdvd::default();
        assert!(!c.write(0x04, 0x00));
        assert_eq!(c.read(0x05), N_BUSY);
        assert!(c.advance(ms(2)));
        assert_eq!(c.read(0x05), N_READY);
        // Bit 0 too: the BIOS's CDVDMAN takes bit 1 alone for the power
        // button. It acknowledges bit 0 only.
        assert_eq!(c.read(0x08), 0x03);
        c.write(0x08, 0x01);
        assert_eq!(c.read(0x08) & 0x01, 0);
        c.write(0x08, 0x02);
        assert_eq!(c.read(0x08), 0);
    }

    #[test]
    fn break_drops_the_blocks_read() {
        let mut c = Cdvd::default();
        c.insert(Some(disc(100, DiscKind::Dvd)));
        let read = |c: &mut Cdvd, lsn: u8| {
            for b in [lsn, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0] {
                c.write(0x05, b);
            }
            c.write(0x04, 0x08);
            for _ in 0..1000 {
                c.advance(ms(1));
            }
        };
        read(&mut c, 5);
        assert_eq!(c.blocks.len(), 2);
        assert!(c.write(0x07, 1));
        assert_eq!(c.read(0x08), INTR_COMMAND_END);
        assert_eq!(c.read(0x05), N_READY);
        // The next read's first block is its own.
        read(&mut c, 40);
        assert_eq!(c.blocks.len(), 2);
        assert_eq!(c.blocks[0][12], 40);
    }

    /// A disc of `sectors` sectors, each filled with its number's low byte.
    fn disc(sectors: u32, kind: DiscKind) -> Inserted {
        struct Pattern;
        impl FileReader for Pattern {
            fn read_at(&mut self, _: usize, offset: u64, buf: &mut [u8]) -> Result<(), texel_disc::ReadError> {
                buf.fill((offset / DATA_SECTOR_SIZE as u64) as u8);
                Ok(())
            }
        }
        let layout = texel_disc::Layout::single_file("disc.iso", u64::from(sectors) * 2048).expect("a layout");
        Inserted::new(Disc::new(layout, Box::new(Pattern)), kind)
    }

    #[test]
    fn dvd_reads_take_time_and_fill_blocks() {
        let mut c = Cdvd::default();
        c.insert(Some(disc(100, DiscKind::Dvd)));
        assert_eq!(c.read(0x0F), 0x14);
        // ReadDvd: sector 5, 3 sectors.
        for b in [5, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0] {
            c.write(0x05, b);
        }
        c.write(0x04, 0x08);
        assert_eq!(c.read(0x0A), drive::READING);
        // Stopped: it spins up first (a third of a second).
        assert!(!c.advance(ms(300)));
        assert!(c.blocks.is_empty());
        // Not done while a block waits for DMA.
        for _ in 0..100 {
            assert!(!c.advance(ms(1)));
        }
        assert_eq!(c.blocks.len(), 3);
        assert_eq!(c.read(0x0A), drive::READING);
        // DMA takes them: then it is.
        let b: Vec<_> = c.blocks.drain(..).collect();
        assert!(c.advance(ms(1)));
        assert_eq!(c.read(0x08), INTR_COMMAND_END);
        assert_eq!(c.read(0x0A), drive::PAUSED);
        assert_eq!(b.len(), 3);
        assert_eq!(b[0].len(), 2064);
        assert_eq!(b[0][..4], [0x20, 0x03, 0x00, 0x05]);
        assert_eq!(b[2][12], 7);
    }

    /// The drive reads ahead (PCSX2's model): after a read it fills a
    /// buffer of 16 sectors, which the next read on from there takes at
    /// once; a read further away seeks, and one close by but not buffered
    /// waits half a rotation and a sector.
    #[test]
    fn the_drive_reads_ahead() {
        let mut c = Cdvd::default();
        c.insert(Some(disc(100_000, DiscKind::Dvd)));
        // ReadDvd of `n` sectors from `lsn` at CLV 2x (held to 1.6x); the
        // cycles until it completes, DMA taking the blocks at once.
        let read = |c: &mut Cdvd, lsn: u32, n: u8| -> u64 {
            for b in lsn.to_le_bytes().into_iter().chain([n, 0, 0, 0, 0, 2, 0]) {
                c.write(0x05, b);
            }
            c.write(0x04, 0x08);
            let mut t = 0;
            loop {
                t += 100;
                let done = c.advance(100);
                c.blocks.clear();
                if done {
                    c.write(0x08, 0xFF);
                    return t;
                }
                assert!(t < ms(1000), "the read never ends");
            }
        };
        let sector = IOP_CLOCK * 10 / (675 * 16);
        let dma = 2064 / 4 * 12;
        // Spinning up first.
        assert!(read(&mut c, 5, 3) > ms(333));
        // Idle: the buffer fills.
        c.advance(ms(100));
        assert_eq!((c.ahead, c.ahead_in), (16, None));
        // On from there: at DMA's pace.
        let t = read(&mut c, 8, 3);
        assert!(t <= 3 * dma + 200, "{t}");
        // A few sectors on: still buffered.
        let t = read(&mut c, 13, 1);
        assert!(t <= dma + 200, "{t}");
        // Far: a fast seek (30 ms), then reading on from there.
        let t = read(&mut c, 1000, 1);
        assert!((ms(30)..ms(30) + 2 * dma).contains(&t), "{t}");
        // Back a little: not buffered, half a rotation then the sector.
        let half = c.rotation_time(995) / 2;
        let t = read(&mut c, 995, 1);
        assert!((half + sector..half + sector + dma + 200).contains(&t), "{t}");
    }

    /// A dual-layer DVD (both layers in its image): the table of contents
    /// gives two layers and the first one's last sector, the second
    /// layer's sectors their layer in their headers.
    #[test]
    fn dual_layer_dvds_give_their_layer_break() {
        struct Image(Vec<u8>);
        impl FileReader for Image {
            fn read_at(&mut self, _: usize, offset: u64, buf: &mut [u8]) -> Result<(), texel_disc::ReadError> {
                let at = offset as usize;
                buf.copy_from_slice(&self.0[at..at + buf.len()]);
                Ok(())
            }
        }
        // 80 sectors: the first layer's volume is 40, the second's
        // descriptor at 40 (its volume from 24).
        let mut image = vec![0u8; 80 * DATA_SECTOR_SIZE];
        for (at, size) in [(16, 40u32), (40, 40)] {
            let pvd = &mut image[at * DATA_SECTOR_SIZE..][..DATA_SECTOR_SIZE];
            pvd[0] = 1;
            pvd[1..6].copy_from_slice(b"CD001");
            pvd[80..84].copy_from_slice(&size.to_le_bytes());
        }
        let layout = texel_disc::Layout::single_file("disc.iso", image.len() as u64).expect("a layout");
        let mut c = Cdvd::default();
        c.insert(Some(Inserted::new(
            Disc::new(layout, Box::new(Image(image))),
            DiscKind::Dvd,
        )));
        let toc = c.toc();
        assert_eq!(toc[14] & 0x70, 0x30);
        assert_eq!(toc[20..24], (39 + 0x30000u32).to_be_bytes());
        assert_eq!(c.read_block(23, 2064)[0], 0x20);
        assert_eq!(c.read_block(24, 2064)[..4], [0x21, 0x03, 0x00, 24]);
        // A single layer: no break.
        c.insert(Some(disc(100, DiscKind::Dvd)));
        assert_eq!(c.toc()[14], 0);
        assert_eq!(c.toc()[20..24], (99 + 0x30000u32).to_be_bytes());
    }
}
