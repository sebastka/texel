//! The SIF (subsystem interface): how the EE and the IOP talk. Mailbox and
//! flag registers that both see (at 0x1000F200 on the EE, 0x1D000000 on
//! the IOP), and two FIFOs fed and drained by DMA: SIF0 from the IOP to
//! the EE, SIF1 from the EE to the IOP.

use std::collections::VecDeque;

/// FIFO capacity, in words: the transfers stop when it is full and go on
/// when the other side has drained it.
pub const FIFO_WORDS: usize = 32;

/// The EE and the IOP see each other's side of the SIF only every
/// `EPOCH` slices of the machine's loop (see `Ps2::run`): each runs that
/// long on its own, then they exchange what they wrote. A FIFO takes up to
/// `EPOCH` times its capacity meanwhile (as if drained every slice).
pub const EPOCH: usize = 16;

/// The registers both sides see.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SifRegs {
    /// Main (EE) to sub (IOP) command and flags, and the reverse.
    pub mscom: u32,
    pub smcom: u32,
    pub msflg: u32,
    pub smflg: u32,
    pub ctrl: u32,
    pub bd6: u32,
}

impl SifRegs {
    /// `offset`: from 0x1000F200.
    pub fn ee_read(&self, offset: u32) -> u32 {
        match offset {
            0x00 => self.mscom,
            0x10 => self.smcom,
            0x20 => self.msflg,
            0x30 => self.smflg,
            0x40 => self.ctrl | 0xF000_0102,
            0x60 => self.bd6,
            _ => 0,
        }
    }

    pub fn ee_write(&mut self, offset: u32, v: u32) {
        match offset {
            0x00 => self.mscom = v,
            // The EE sets its own flags, and clears the IOP's.
            0x20 => self.msflg |= v,
            0x30 => self.smflg &= !v,
            0x40 => self.ctrl = (self.ctrl & !0x100) | (v & 0x100),
            0x60 => self.bd6 = v,
            _ => {}
        }
    }

    /// `offset`: from 0x1D000000.
    pub fn iop_read(&self, offset: u32) -> u32 {
        match offset {
            0x00 => self.mscom,
            0x10 => self.smcom,
            0x20 => self.msflg,
            0x30 => self.smflg,
            0x40 => self.ctrl | 0xF000_0002,
            0x60 => self.bd6,
            _ => 0,
        }
    }

    pub fn iop_write(&mut self, offset: u32, v: u32) {
        match offset {
            0x10 => self.smcom = v,
            // The IOP sets its own flags, and clears the EE's.
            0x20 => self.msflg &= !v,
            0x30 => self.smflg |= v,
            0x40 => {
                if v & 0xA0 != 0 {
                    self.ctrl = (self.ctrl & !0xF000) | 0x2000;
                }
                if self.ctrl & v != 0 {
                    self.ctrl &= !v;
                } else {
                    self.ctrl |= v;
                }
            }
            0x60 => self.bd6 = v,
            _ => {}
        }
    }
}

/// A register write, for the exchange: (slice in the epoch, offset, value).
pub type Write = (u32, u32, u32);

/// The registers after an epoch, from those at its start (`base`): both
/// sides' writes made again in the order of their slices (the EE's first
/// in the same slice), each side's in its order. Both sides work it out
/// alike, each from its own writes and the other's.
fn merge(base: SifRegs, ee: &[Write], iop: &[Write]) -> SifRegs {
    let mut all: Vec<(u32, bool, u32, u32)> = ee.iter().map(|&(t, o, v)| (t, false, o, v)).collect();
    all.extend(iop.iter().map(|&(t, o, v)| (t, true, o, v)));
    all.sort_by_key(|&(t, by_iop, ..)| (t, by_iop));
    let mut regs = base;
    for (_, by_iop, o, v) in all {
        if by_iop {
            regs.iop_write(o, v);
        } else {
            regs.ee_write(o, v);
        }
    }
    regs
}

/// The EE reaching into the IOP's side (see `IopSide::access`): `width`
/// bytes, at `pa`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Access {
    Read { pa: u32, width: u8 },
    Write { pa: u32, width: u8, value: u128 },
}

/// What the IOP's side runs the controllers and the microphones with,
/// set by the host between epochs.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Input {
    Buttons(u8, u16),
    Axes(u8, [u8; 4]),
    AnalogButton(u8),
    /// SingStar's microphones plugged in (the first USB port) or out.
    Microphones(bool),
    /// The microphones' samples (left, right) at a rate.
    Sound(u32, Vec<[i16; 2]>),
}

/// From the EE's side to the IOP's, before each epoch: what the EE's side
/// did in the last (its register writes, SIF1's words, SIF0's words it had
/// not taken at its end), then the epoch to run: its slices (none: only
/// the exchange) and the video timing (`Bus::timing`), and the host's
/// input since the last.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ToIop {
    pub writes: Vec<Write>,
    pub sif1: Vec<u32>,
    pub sif0_left: u32,
    pub slices: u32,
    pub timing: (u64, u64, u64),
    pub input: Vec<Input>,
}

/// From the IOP's side to the EE's, after each epoch: its register writes,
/// SIF0's words, and SIF1's words it had not taken at its end.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ToEe {
    pub writes: Vec<Write>,
    pub sif0: Vec<u32>,
    pub sif1_left: u32,
    /// The controllers (the first two ports): analog, and the motors'
    /// speeds (small, large).
    pub pads: [(bool, (u8, u8)); 2],
}

/// The IOP's side: its view of the registers, and the FIFOs as saved.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Sif {
    /// The IOP's view (between epochs, both sides').
    pub regs: SifRegs,
    /// How often the EE read SMFLG: polling it means waiting for the IOP.
    pub smflg_reads: u64,
    /// SIF0 (IOP → EE): what the EE has yet to take. The EE's while the
    /// machine runs (`SifPort::sif0`), here between runs, to be saved.
    pub sif0: VecDeque<u32>,
    /// SIF1 (EE → IOP): what the IOP has yet to take.
    pub sif1: VecDeque<u32>,
    /// Words moved so far: SIF0 (IOP → EE) and SIF1, for diagnostics.
    pub sif0_words: u64,
    pub sif1_words: u64,
    /// The registers at the epoch's start.
    #[serde(skip)]
    base: SifRegs,
    /// SIF0's words this epoch, for the EE after it.
    #[serde(skip)]
    pub sif0_out: Vec<u32>,
    /// Room for them: the FIFO's, less what the EE had not taken.
    #[serde(skip)]
    pub sif0_room: usize,
    /// The IOP's register writes in its last epoch.
    #[serde(skip)]
    writes: Vec<Write>,
    /// The slice of the epoch the IOP is in.
    #[serde(skip)]
    pub now: u32,
    /// The register writes, for diagnostics, the first 64: (offset, value).
    #[serde(skip)]
    pub iop_writes: Vec<(u32, u32)>,
    /// Transfer tags, for diagnostics: (who, tag word 0, word 1).
    #[serde(skip)]
    pub tags: Vec<(&'static str, u32, u32)>,
    /// Command packets (blocks of up to 16 words), for diagnostics.
    #[serde(skip)]
    pub packets: Vec<(&'static str, Vec<u32>)>,
}

/// A FIFO's room for an epoch: as if drained every slice.
const EPOCH_ROOM: usize = FIFO_WORDS * EPOCH;

impl Sif {
    /// Keeps the last 40 packets.
    pub fn log_packet(&mut self, dir: &'static str, p: Vec<u32>) {
        if self.packets.len() == 40 {
            self.packets.remove(0);
        }
        self.packets.push((dir, p));
    }

    pub fn log_tag(&mut self, who: &'static str, w0: u32, w1: u32) {
        if self.tags.len() < 200 {
            self.tags.push((who, w0, w1));
        }
    }

    /// `offset`: from 0x1D000000.
    pub fn iop_read(&self, offset: u32) -> u32 {
        self.regs.iop_read(offset)
    }

    pub fn iop_write(&mut self, offset: u32, v: u32) {
        if self.iop_writes.len() < 64 {
            self.iop_writes.push((offset, v));
        }
        self.regs.iop_write(offset, v);
        self.writes.push((self.now, offset, v));
    }

    /// Words SIF0 takes now.
    pub fn sif0_space(&self) -> usize {
        self.sif0_room.saturating_sub(self.sif0_out.len())
    }

    /// A word into SIF0.
    pub fn push_sif0(&mut self, w: u32) {
        self.sif0_out.push(w);
        self.sif0_words += 1;
    }

    /// Before an epoch: the EE's side's last, with the IOP's own (both
    /// sides then see the same registers).
    pub fn take(&mut self, msg: &ToIop) {
        if !msg.writes.is_empty() || !self.writes.is_empty() {
            self.regs = merge(self.base, &msg.writes, &self.writes);
            self.writes.clear();
        }
        self.base = self.regs;
        self.sif1.extend(&msg.sif1);
        self.sif0_room = EPOCH_ROOM.saturating_sub(msg.sif0_left as usize);
    }

    /// After an epoch: what the EE's side takes (the writes are kept, for
    /// the merge at `take`).
    pub fn give(&mut self) -> ToEe {
        ToEe {
            writes: self.writes.clone(),
            sif0: std::mem::take(&mut self.sif0_out),
            sif1_left: self.sif1.len() as u32,
            pads: Default::default(),
        }
    }
}

/// The EE's side: its view of the registers, SIF0's words for it, SIF1's
/// from it.
#[derive(Clone, Debug, Default)]
pub struct SifPort {
    pub regs: SifRegs,
    /// Both sides' view at the epoch's start.
    base: SifRegs,
    pub sif0: VecDeque<u32>,
    pub sif1_out: Vec<u32>,
    /// Room for them: the FIFO's, less what the IOP had not taken.
    pub sif1_room: usize,
    writes: Vec<Write>,
    /// The last epoch's writes and SIF1 words, for the IOP's side.
    sent: (Vec<Write>, Vec<u32>),
    /// The slice of the epoch the EE is in.
    pub now: u32,
    pub smflg_reads: u64,
}

impl SifPort {
    /// `offset`: from 0x1000F200.
    pub fn ee_read(&mut self, offset: u32) -> u32 {
        if offset == 0x30 {
            self.smflg_reads += 1;
        }
        self.regs.ee_read(offset)
    }

    pub fn ee_write(&mut self, offset: u32, v: u32) {
        self.regs.ee_write(offset, v);
        self.writes.push((self.now, offset, v));
    }

    /// Words SIF1 takes now.
    pub fn sif1_space(&self) -> usize {
        self.sif1_room.saturating_sub(self.sif1_out.len())
    }

    /// Before the machine runs, from the IOP's side as saved (between
    /// runs): SIF0's words not taken come back to the EE, both sides see
    /// the same registers.
    pub fn resume(&mut self, iop: &mut Sif) {
        iop.base = iop.regs;
        iop.writes.clear();
        self.sif0 = std::mem::take(&mut iop.sif0);
        self.smflg_reads = iop.smflg_reads;
        self.regs = iop.regs;
        self.base = iop.regs;
        self.writes.clear();
        self.sent = Default::default();
        self.sif1_room = EPOCH_ROOM.saturating_sub(iop.sif1.len());
    }

    /// After it ran (its last message sent): SIF0's words not taken go to
    /// the IOP's side, to be saved.
    pub fn settle(&mut self, iop: &mut Sif) {
        iop.sif0 = std::mem::take(&mut self.sif0);
        iop.smflg_reads = self.smflg_reads;
    }

    /// Before an epoch: the message for the IOP's side, with the next
    /// epoch's `slices` and `timing`, and the host's `input`.
    pub fn give(&mut self, slices: u32, timing: (u64, u64, u64), input: Vec<Input>) -> ToIop {
        let (writes, sif1) = std::mem::take(&mut self.sent);
        ToIop {
            writes,
            sif1,
            sif0_left: self.sif0.len() as u32,
            slices,
            timing,
            input,
        }
    }

    /// After an epoch: the IOP's side's, with the EE's own (both then see
    /// the same registers); the EE's is the next message's.
    pub fn take(&mut self, msg: ToEe) {
        if !self.writes.is_empty() || !msg.writes.is_empty() {
            self.regs = merge(self.base, &self.writes, &msg.writes);
        }
        self.base = self.regs;
        self.sif0.extend(msg.sif0);
        self.sif1_room = EPOCH_ROOM.saturating_sub(msg.sif1_left as usize + self.sif1_out.len());
        self.sent = (std::mem::take(&mut self.writes), std::mem::take(&mut self.sif1_out));
    }
}

/// The messages between the two sides as bytes, for the link between
/// workers.
macro_rules! bytes {
    ($($t:ty),*) => {$(
        impl $t {
            pub fn to_bytes(&self) -> Vec<u8> {
                postcard::to_stdvec(self).expect("serialising to memory cannot fail")
            }

            pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
                postcard::from_bytes(bytes).map_err(|e| e.to_string())
            }
        }
    )*};
}

bytes!(ToIop, ToEe, Access);

#[cfg(test)]
mod tests {
    use super::*;

    /// An exchange between epochs, as `Ps2::run` makes it: the EE's side's
    /// message, the IOP's epoch (`run`), the reply.
    fn exchange(ee: &mut SifPort, iop: &mut Sif, run: impl FnOnce(&mut Sif)) {
        let msg = ee.give(1, (0, 0, 0), Vec::new());
        iop.take(&msg);
        run(iop);
        ee.take(iop.give());
    }

    #[test]
    fn flags_are_set_by_one_side_and_cleared_by_the_other() {
        let mut iop = Sif::default();
        let mut ee = SifPort::default();
        ee.resume(&mut iop);
        exchange(&mut ee, &mut iop, |iop| iop.iop_write(0x30, 0x1_0000));
        assert_eq!(ee.ee_read(0x30), 0x1_0000);
        ee.ee_write(0x30, 0x1_0000);
        exchange(&mut ee, &mut iop, |_| {});
        // The EE's write reaches the IOP's side with the next message.
        exchange(&mut ee, &mut iop, |iop| assert_eq!(iop.iop_read(0x30), 0));
        ee.ee_write(0x20, 0x2_0000);
        ee.ee_write(0x20, 0x1);
        exchange(&mut ee, &mut iop, |_| {});
        exchange(&mut ee, &mut iop, |iop| {
            assert_eq!(iop.iop_read(0x20), 0x2_0001);
            iop.iop_write(0x20, 0x2_0000);
        });
        assert_eq!(ee.ee_read(0x20), 0x1);
    }

    /// Writes of the same epoch are made in the order of their slices, on
    /// both sides alike.
    #[test]
    fn writes_of_an_epoch_are_ordered_by_slice() {
        let mut iop = Sif::default();
        let mut ee = SifPort::default();
        ee.resume(&mut iop);
        ee.ee_write(0x20, 1);
        exchange(&mut ee, &mut iop, |_| {});
        // The IOP clears the flag in slice 2; the EE sets it again in 5.
        ee.now = 5;
        ee.ee_write(0x20, 1);
        exchange(&mut ee, &mut iop, |iop| {
            iop.now = 2;
            iop.iop_write(0x20, 1);
        });
        assert_eq!(ee.ee_read(0x20), 1);
        exchange(&mut ee, &mut iop, |iop| assert_eq!(iop.iop_read(0x20), 1));
    }

    /// FIFO words reach the other side between epochs, within its room.
    #[test]
    fn fifo_words_cross_between_epochs() {
        let mut iop = Sif::default();
        let mut ee = SifPort::default();
        ee.resume(&mut iop);
        assert_eq!(ee.sif1_space(), EPOCH_ROOM);
        ee.sif1_out.extend([1, 2, 3, 4]);
        exchange(&mut ee, &mut iop, |iop| {
            assert!(iop.sif1.is_empty());
            iop.sif0_room = EPOCH_ROOM;
            iop.push_sif0(9);
        });
        assert_eq!(ee.sif0, [9]);
        assert_eq!(ee.sif1_space(), EPOCH_ROOM - 4);
        exchange(&mut ee, &mut iop, |iop| {
            assert_eq!(iop.sif1, [1, 2, 3, 4]);
            assert_eq!(iop.sif0_space(), EPOCH_ROOM - 1);
        });
        ee.settle(&mut iop);
        assert_eq!(iop.sif0, [9]);
    }
}
