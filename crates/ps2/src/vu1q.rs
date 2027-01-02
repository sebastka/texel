//! VU1's work, queued. What VIF1 asks of VU1 (data, microcode, programs to
//! run), its DIRECT data (path 2, kept in order with VU1's XGKICKs), and
//! the programs the EE starts, wait here in order; they run when something
//! needs what VU1 and the GIF and GS own (`Bus::sync_vu1`): the EE or a DMA
//! touching VU1's memory, the GIF's path 3, the GS's registers, a save state.
//! The vertical blank does not wait for VU1: its place in the stream is
//! kept (`Vu1Queue::pass_blank`), VU1 at most `BEHIND` of them late.
//!
//! Those points depend on the EE's side only, so a run is the same each
//! time. What VU1 sends the GS reaches it then rather than when the program
//! starts: later than an instant VU1, as a real one, which runs beside the
//! EE, would.
//!
//! With a `Vu1Backend`, the queue is a stream of bytes (VIF1's words, the
//! EE's starts and resets), handed to another thread or worker as it is: a
//! `Vu1Engine` there runs a VIF1 and VU1 of its own while the EE goes on,
//! and what VU1 sent the GIF comes back as records (runs of quadwords by
//! path) the sync passes to the real GIF and GS, in order.
//! VU1's state comes back when the EE side reads VU1's memory or saves;
//! the EE side's writes to it go to the engine too. Without a backend, VU1
//! runs at once on the bus's VU1 (nothing else sees it before a sync), its
//! GIF output recorded the same way and replayed at the same points: a
//! machine with VU1 elsewhere and one without go the same way (netplay,
//! save states).

use crate::gif::Gif;
use crate::gs::Gs;
use crate::vif::{Direct, Third, Vif, VuSink};
use crate::vu::Vu;

/// VU1's micro memory, in bytes.
const MICRO: u32 = 16 * 1024;

/// With a backend, a batch goes as soon as it is this long (bytes).
const BATCH: usize = 64 * 1024;

/// Operations.
mod op {
    /// A program the EE starts: u8 flags (1: pc, 2: itop, 4: top), then those
    /// given (u32 pc, u16 itop, u16 top).
    pub const START: u8 = 4;
    pub const RESET: u8 = 6;
    /// The EE side's write to VU1's memory: u32 offset in its window
    /// (micro memory, then data), u8 n, n bytes.
    pub const POKE: u8 = 7;
    /// VU1's, the GIF's and VIF1's states, from the EE side (a state
    /// loaded): u32 n, n bytes (postcard of the three, and `Vu::after_t`).
    pub const LOAD: u8 = 8;
    /// VU1's state wanted (a `STATE` record).
    pub const REPORT: u8 = 9;
    /// VIF1's words, for the engine's VIF1: u32 n, n u32s.
    pub const VIF: u8 = 10;
    /// VIF1's place in its quadword of input (`Vif::qpos`): u8.
    pub const QPOS: u8 = 11;
    /// FBRST's TE1 (`Vu::t_enabled`): u8.
    pub const TE: u8 = 12;
    /// `Vu::exact_adds` (bit 0) and `Vu::exact_divider` (bit 1): u8.
    pub const EXACT: u8 = 13;
    /// Nothing: puts VIF1's words at a multiple of 4 bytes (`Stream::align`).
    pub const PAD: u8 = 14;
    /// A block of VU1's memory wanted (a `BLOCK` record): u8, its number.
    pub const PEEK: u8 = 15;
}

/// Records, what comes back.
mod rec {
    /// Quadwords on a path: u8 path, u32 n, n u128s.
    pub const PATH: u8 = 1;
    /// An XGKICK's packet ends (the GIF's path 1 is reset).
    pub const KICK_END: u8 = 2;
    /// VU1's state: u32 n, n bytes (postcard, with `Vu::after_t`).
    pub const STATE: u8 = 3;
    /// The GS's SIGNAL, FINISH or LABEL (or a readback's registers, see
    /// `Gif::follow`) written by VU1's GIF data, when
    /// that data goes to the GS directly (`Vu1Engine::set_split`): u8 path,
    /// u8 register, u64 value.
    pub const REG: u8 = 4;
    /// In a forwarded stream: the GIF data of VU1's engine's batches
    /// `first` to `upto` (u32 each, counted from 1) goes here; batches
    /// before `first` are dropped (their records were).
    pub const VU1: u8 = 5;
    /// A T bit ended VU1's program (`Vu::t_stopped`): the EE side's INTC
    /// gets VU1's interrupt when this is replayed.
    pub const T_STOP: u8 = 6;
    /// A block of VU1's memory: u8 number, `BLOCK_LEN` bytes.
    pub const BLOCK: u8 = 7;
}

/// The EE side's reads of VU1's memory bring a block of this many bytes over,
/// not all of its state: The Sims reads a few words some 200 times a frame.
const BLOCK_LEN: usize = 1024;

/// Block `n` of VU1's window (micro memory, then data).
fn block(vu: &mut Vu, n: u8) -> &mut [u8] {
    let (at, micro) = (usize::from(n) * BLOCK_LEN, vu.micro.len());
    if at < micro {
        &mut vu.micro[at..at + BLOCK_LEN]
    } else {
        &mut vu.data[at - micro..at - micro + BLOCK_LEN]
    }
}

/// A byte stream of tagged entries, consecutive ones of a kind merged.
#[derive(Clone, Debug, Default)]
pub(crate) struct Stream {
    buf: Vec<u8>,
    /// The open run: its tag, key (a path), the address the next element
    /// must have to join it, and where its count is.
    run: Option<(u8, u32, u32, usize)>,
}

impl Stream {
    fn put(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// An entry that is not a run.
    fn tag(&mut self, tag: u8) {
        self.run = None;
        self.buf.push(tag);
    }

    /// One more element of a run: joins the open one when it can (`at`, the
    /// element's address, is the one expected), else starts one with the
    /// header bytes given (the count follows them). The element's bytes
    /// come next.
    fn element(&mut self, tag: u8, key: u32, at: u32, step: u32, header: &[u8]) {
        self.elements(tag, key, at, step, header, 1);
    }

    /// `n` elements (`step` apart), as `element`.
    fn elements(&mut self, tag: u8, key: u32, at: u32, step: u32, header: &[u8], n: u32) {
        let after = at.wrapping_add(step.wrapping_mul(n));
        if let Some((t, k, next, count)) = &mut self.run
            && *t == tag
            && *k == key
            && *next == at
        {
            *next = after;
            let c = &mut self.buf[*count..*count + 4];
            let total = u32::from_le_bytes((&*c).try_into().expect("4 bytes")) + n;
            c.copy_from_slice(&total.to_le_bytes());
            return;
        }
        self.buf.push(tag);
        self.put(header);
        self.run = Some((tag, key, after, self.buf.len()));
        self.put(&n.to_le_bytes());
    }

    /// If a run of `tag` starts next, with no header: its elements at a
    /// multiple of 4 bytes.
    fn align(&mut self, tag: u8) {
        if !matches!(self.run, Some((t, ..)) if t == tag) {
            // The tag and the count go before them.
            while (self.buf.len() + 5) % 4 != 0 {
                self.tag(op::PAD);
            }
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// Takes `buf` back (emptied) for its room.
    fn reuse(&mut self, mut buf: Vec<u8>) {
        if self.buf.is_empty() {
            buf.clear();
            self.buf = buf;
        }
    }

    pub(crate) fn take(&mut self) -> Vec<u8> {
        self.run = None;
        std::mem::take(&mut self.buf)
    }

    /// A path's quadword (a record).
    pub(crate) fn path(&mut self, path: usize, q: u128) {
        self.element(rec::PATH, path as u32, 0, 0, &[path as u8]);
        self.put(&q.to_le_bytes());
    }

    /// A path's quadwords, as bytes (a record).
    pub(crate) fn path_bytes(&mut self, path: usize, bytes: &[u8]) {
        self.elements(rec::PATH, path as u32, 0, 0, &[path as u8], (bytes.len() / 16) as u32);
        self.put(bytes);
    }

    /// Its bytes added to `out`; emptied (keeping its room).
    pub(crate) fn drain_into(&mut self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.buf);
        self.buf.clear();
        self.run = None;
    }

    pub(crate) fn kick_end(&mut self) {
        self.tag(rec::KICK_END);
    }

    pub(crate) fn t_stop(&mut self) {
        self.tag(rec::T_STOP);
    }

    pub(crate) fn reg(&mut self, path: usize, r: u8, v: u64) {
        self.tag(rec::REG);
        self.put(&[path as u8, r]);
        self.put(&v.to_le_bytes());
    }

    pub(crate) fn vu1(&mut self, first: u32, upto: u32) {
        self.tag(rec::VU1);
        self.put(&first.to_le_bytes());
        self.put(&upto.to_le_bytes());
    }

    fn sized(&mut self, tag: u8, bytes: &[u8]) {
        self.tag(tag);
        self.put(&(bytes.len() as u32).to_le_bytes());
        self.put(bytes);
    }
}

/// Reads a stream.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn bytes(&mut self, n: usize) -> &'a [u8] {
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        head
    }
    fn u8(&mut self) -> u8 {
        self.bytes(1)[0]
    }
    fn u16(&mut self) -> u16 {
        u16::from_le_bytes(self.bytes(2).try_into().expect("2 bytes"))
    }
    fn u32(&mut self) -> u32 {
        u32::from_le_bytes(self.bytes(4).try_into().expect("4 bytes"))
    }
    fn u64(&mut self) -> u64 {
        u64::from_le_bytes(self.bytes(8).try_into().expect("8 bytes"))
    }
}

/// Puts `new` (deserialised) in `vu`'s place, keeping what is not saved
/// (its compiled programs, which check micro memory again).
fn install(vu: &mut Vu, mut new: Vu) {
    new.jit = vu.jit.take();
    new.t_enabled = vu.t_enabled;
    new.exact_adds = vu.exact_adds;
    new.exact_divider = vu.exact_divider;
    new.micro_gen = vu.micro_gen + 1;
    *vu = new;
}

/// Runs a stream of operations on `vu`, its XGKICKs and DIRECT data to
/// `gif` and `gs` (which, in an engine, record them).
fn execute(ops: &[u8], vu: &mut Vu, gif: &mut Gif, gs: &mut Gs, vif: &mut Vif, words: &mut Vec<u32>) {
    let mut r = Reader(ops);
    let mut d = Direct { vu, gif, gs };
    while !r.0.is_empty() {
        match r.u8() {
            op::START => {
                let flags = r.u8();
                let pc = (flags & 1 != 0).then(|| r.u32());
                let itop = if flags & 2 != 0 { r.u16() } else { d.vu.itop };
                let top = (flags & 4 != 0).then(|| r.u16());
                match pc {
                    Some(pc) if itop == d.vu.itop && top.is_none() => d.start_at(pc),
                    _ => d.start(pc, itop, top),
                }
            }
            op::RESET => d.reset(),
            op::POKE => {
                let at = r.u32() as usize;
                let n = r.u8() as usize;
                let bytes = r.bytes(n);
                let micro = d.vu.micro.len();
                if at < micro {
                    d.vu.micro[at..at + n].copy_from_slice(bytes);
                    d.vu.micro_gen += 1;
                } else {
                    d.vu.data[at - micro..at - micro + n].copy_from_slice(bytes);
                }
            }
            op::LOAD => {
                let n = r.u32() as usize;
                let (mut vu, gif, v, after_t): (Vu, Gif, Vif, _) =
                    postcard::from_bytes(r.bytes(n)).expect("a state from the EE side");
                vu.after_t = after_t;
                *vif = v;
                install(d.vu, vu);
                let capture = d.gif.capture.take();
                *d.gif = gif;
                d.gif.capture = capture;
            }
            op::VIF => {
                let n = r.u32() as usize;
                let bytes = r.bytes(4 * n);
                // As they are (`Stream::align`), wherever the batch itself
                // is aligned.
                let words = bytemuck::try_cast_slice(bytes).unwrap_or_else(|_| {
                    words.clear();
                    words.extend(bytes.as_chunks::<4>().0.iter().map(|w| u32::from_le_bytes(*w)));
                    words
                });
                // The EE side's VIF1 stalls (these are the words it took
                // in one go): not this one.
                vif.mask_irq = true;
                vif.write(words, &mut d);
            }
            op::QPOS => vif.qpos = r.u8(),
            op::PAD => {}
            op::TE => d.vu.t_enabled = r.u8() != 0,
            op::EXACT => {
                let bits = r.u8();
                (d.vu.exact_adds, d.vu.exact_divider) = (bits & 1 != 0, bits & 2 != 0);
            }
            op::REPORT => {
                let state = postcard::to_stdvec(&(&*d.vu, &d.vu.after_t)).expect("serialising to memory cannot fail");
                if let Some(c) = d.gif.capture.as_mut() {
                    c.sized(rec::STATE, &state);
                }
            }
            op::PEEK => {
                let n = r.u8();
                if let Some(c) = d.gif.capture.as_mut() {
                    c.tag(rec::BLOCK);
                    c.put(&[n]);
                    c.put(block(d.vu, n));
                }
            }
            t => panic!("VU1 queue: unknown operation {t}"),
        }
    }
}

/// Whether the VIF words in `range` may hold a quadword writing SIGNAL, FINISH
/// or LABEL: the register's number, then zeros. Not a value alike written to another
/// register (TEX1's 0x60, in every texture's setup): registers' numbers come
/// two words before it (the last quadword's, or a tag's) and after it.
fn signal_data(words: &[u32], range: std::ops::Range<usize>) -> bool {
    let register = |at: usize| {
        words
            .get(at..at + 2)
            .is_some_and(|w| matches!(w[0], 1..=0x5F) && w[1] == 0)
    };
    let signal = |k: usize| {
        matches!(words[k], 0x60..=0x62)
            && words.get(k + 1).is_none_or(|&next| next == 0)
            && !(k >= 2 && register(k - 2) && register(k + 2))
    };
    // Sixteen words at once first: few have such a number.
    let start = range.start;
    words[range].chunks(16).enumerate().any(|(c, chunk)| {
        chunk.iter().fold(false, |any, w| any | (w.wrapping_sub(0x60) <= 2))
            && (0..chunk.len()).any(|k| signal(start + 16 * c + k))
    })
}

/// Whether a quadword whose third word is one of those in `range` (its
/// first, then every fourth) writes SIGNAL, FINISH or LABEL.
fn third_signals(words: &[u32], range: std::ops::Range<usize>) -> bool {
    let number = |w: u32| w.wrapping_sub(0x60) <= 2;
    let signal = |k: usize| number(words[k]) && words.get(k + 1).is_none_or(|&w| w == 0);
    if range.is_empty() {
        return false;
    }
    // Four quadwords at once first: few have such a number.
    let start = range.start;
    let (sixteens, _) = words[range.clone()].as_chunks::<16>();
    sixteens.iter().enumerate().any(|(c, w)| {
        (number(w[0]) | number(w[4]) | number(w[8]) | number(w[12])) && (0..4).any(|k| signal(start + 16 * c + 4 * k))
    }) || (start + 16 * sixteens.len()..range.end).step_by(4).any(signal)
}

/// Passes what an engine recorded to the real GIF and GS, and VU1's state
/// to `vu`. Whether the GS's SIGNAL, FINISH or LABEL were among it, apart
/// (`rec::REG`: an engine whose data goes to the GS elsewhere), on path 1.
/// The first `applied` on path 2 were written already (`Vu1Queue::signal`).
/// `still`: none of it writes GS memory.
fn replay(records: &[u8], vu: &mut Vu, gif: &mut Gif, gs: &mut Gs, mut applied: usize, still: bool) -> (bool, bool) {
    let mut r = Reader(records);
    let mut signals = false;
    let mut t_stop = false;
    while !r.0.is_empty() {
        match r.u8() {
            rec::PATH => {
                let path = r.u8() as usize;
                let n = r.u32() as usize;
                gif.write_bytes(path, r.bytes(16 * n), gs);
            }
            rec::KICK_END => gif.end_kick(),
            rec::STATE => {
                let n = r.u32() as usize;
                let (mut new, after_t): (Vu, _) = postcard::from_bytes(r.bytes(n)).expect("a state from the engine");
                new.after_t = after_t;
                install(vu, new);
            }
            rec::REG => {
                let path = r.u8();
                let reg = r.u8();
                let value = r.u64();
                // (A readback's registers come this way too, not signals.)
                signals |= path == 0
                    && matches!(
                        reg,
                        crate::gs::reg::SIGNAL | crate::gs::reg::FINISH | crate::gs::reg::LABEL
                    );
                if path == 1 && applied > 0 {
                    applied -= 1;
                } else {
                    gs.write_reg(reg, value);
                }
            }
            rec::VU1 => {
                let first = r.u32();
                gif.forward_vu1(first, r.u32(), still);
            }
            rec::T_STOP => t_stop = true,
            rec::BLOCK => {
                let n = r.u8();
                block(vu, n).copy_from_slice(r.bytes(BLOCK_LEN));
            }
            t => panic!("VU1 queue: unknown record {t}"),
        }
    }
    (signals, t_stop)
}

/// Adds to `records` (an engine's, split: see `Vu1Engine::set_split`)
/// where the GIF data of its batches `first` to `upto` goes.
pub fn mark_vu1(records: &mut Vec<u8>, first: u32, upto: u32) {
    let mut s = Stream {
        buf: std::mem::take(records),
        run: None,
    };
    s.vu1(first, upto);
    *records = s.buf;
}

/// What a GIF forwarded (`Gif::forward_to`), to this GIF and GS; `vu1`
/// gives the GIF data of VU1's engine's batches `first` to `upto` (see
/// `rec::VU1`), records of paths and packet ends. `after` is called after
/// each piece, to take what the GS recorded so far, say.
pub fn replay_forwarded(
    records: &[u8],
    gif: &mut Gif,
    gs: &mut Gs,
    vu1: &mut dyn FnMut(u32, u32) -> Result<Vec<u8>, String>,
    after: &mut dyn FnMut(&mut Gs),
) -> Result<(), String> {
    let mut r = Reader(records);
    while !r.0.is_empty() {
        match r.u8() {
            rec::VU1 if r.0.len() >= 8 => {
                // One at a time: the first are drawn while VU1 makes the
                // next (SSX waits for both).
                for batch in r.u32()..=r.u32() {
                    replay_forwarded(
                        &vu1(batch, batch)?,
                        gif,
                        gs,
                        &mut |_, _| Err("VU1's data within VU1's data".into()),
                        after,
                    )?;
                }
            }
            rec::PATH if r.0.len() >= 5 => {
                let path = r.u8() as usize;
                let n = r.u32() as usize;
                if path > 2 || r.0.len() < 16 * n {
                    return Err("a truncated GIF stream".into());
                }
                gif.write_bytes(path, r.bytes(16 * n), gs);
                after(gs);
            }
            rec::KICK_END => gif.end_kick(),
            t => return Err(format!("not a GIF stream (record {t})")),
        }
    }
    Ok(())
}

/// VU1 elsewhere: runs the batches it is given, in order, while the EE
/// goes on, and gives back what they recorded.
pub trait Vu1Backend {
    /// A batch of operations, to run: taken (`std::mem::take`) or copied;
    /// the queue keeps what is left for its room (a batch is about
    /// 64 KiB, grown again each time otherwise).
    fn send(&mut self, batch: &mut Vec<u8>);
    /// Waits for the batches sent to have run: what they recorded, in
    /// order.
    fn wait(&mut self) -> Vec<u8>;

    /// Where VU1's data goes to the GS directly (see `rec::VU1`): the batches
    /// sent and not placed yet in the GIF's stream, which the caller places
    /// now, before they have run. `wait` still gives their other records.
    fn place(&mut self) -> Option<(u32, u32)> {
        None
    }

    /// Whether `place` can.
    fn places(&self) -> bool {
        false
    }

    /// Waits for the batches sent as of the call `BEHIND` calls ago to have
    /// run. `wait` still gives their records.
    fn catch_up(&mut self) {}

    /// What the last `wait` gave was dropped (a state loaded).
    fn dropped(&mut self) {}
}

/// VU1, run apart from the machine (in a thread or worker of its own): its
/// GIF records what it would send the GS.
pub struct Vu1Engine {
    pub vu: Vu,
    gif: Gif,
    /// Never written: the GIF records instead.
    gs: Gs,
    /// VIF1, fed the EE side's VIF1's words (its UNPACKs, MPGs, MSCALs and
    /// DIRECTs done here).
    vif: Vif,
    words: Vec<u32>,
    /// The last batch's records (`process_in_place`), swapped with the
    /// GIF's stream each batch: both keep their room (a stream grown from
    /// nothing each batch copies itself over and over).
    records: Vec<u8>,
    /// When set (`set_split`): the batches' GIF data goes to the GS
    /// directly (`gs_data`), the records keeping the rest.
    split: Option<Split>,
}

/// A batch's records, split: the GIF data, for the GS; the rest (VU1's
/// state, the GS registers the EE side sees), for the EE side.
#[derive(Default)]
struct Split {
    gs: Vec<u8>,
    rest: Stream,
    /// The records are all GIF data (no state in them): they are the GS's,
    /// not copied into `gs`.
    whole: bool,
}

impl Default for Vu1Engine {
    fn default() -> Self {
        let mut gif = Gif::default();
        gif.capture = Some(Stream::default());
        Self {
            vu: Vu::new(1),
            gif,
            gs: Gs::default(),
            vif: Vif::new(1),
            words: Vec::new(),
            records: Vec::new(),
            split: None,
        }
    }
}

impl Vu1Engine {
    /// Runs a batch: what it recorded.
    pub fn process(&mut self, batch: &[u8]) -> Vec<u8> {
        self.process_in_place(batch).to_vec()
    }

    /// From now on, the GIF data recorded goes apart (`gs_data`): to the
    /// GS directly, which `rec::VU1` records in the EE side's GIF stream
    /// (`Gif::forward_vu1`) place; the records keep VU1's state and the GS's
    /// SIGNAL, FINISH and LABEL writes (`rec::REG`), which the EE side's GS
    /// needs.
    pub fn set_split(&mut self, on: bool) {
        self.split = on.then(Split::default);
    }

    /// The GIF data of the last batch (`set_split`), valid until the next.
    pub fn gs_data(&self) -> &[u8] {
        match &self.split {
            Some(s) if s.whole => &self.records,
            Some(s) => &s.gs,
            None => &[],
        }
    }

    /// Runs a batch: what it recorded, valid until the next batch.
    pub fn process_in_place(&mut self, batch: &[u8]) -> &[u8] {
        // The packets as they stand, followed through the data (a state
        // loaded first: as it has them).
        let follower = self.split.is_some().then(|| match batch.first() {
            Some(&op::LOAD) => {
                let mut r = Reader(&batch[1..]);
                let n = r.u32() as usize;
                postcard::from_bytes::<(Vu, Gif, Vif)>(r.bytes(n))
                    .map(|(_, g, _)| g.follower())
                    .unwrap_or_default()
            }
            _ => self.gif.follower(),
        });
        self.records.clear();
        if let Some(c) = self.gif.capture.as_mut() {
            c.run = None;
            // The stream starts on the buffer the last records were in.
            std::mem::swap(&mut c.buf, &mut self.records);
        }
        execute(
            batch,
            &mut self.vu,
            &mut self.gif,
            &mut self.gs,
            &mut self.vif,
            &mut self.words,
        );
        if let Some(c) = self.gif.capture.as_mut() {
            c.run = None;
            std::mem::swap(&mut c.buf, &mut self.records);
        }
        if let (Some(split), Some(mut follower)) = (self.split.as_mut(), follower) {
            split.gs.clear();
            split.rest.buf.clear();
            split.rest.run = None;
            split.whole = true;
            let mut r = Reader(&self.records);
            while !r.0.is_empty() {
                let at = r.0;
                let done = self.records.len() - at.len();
                match r.u8() {
                    rec::PATH => {
                        let path = r.u8() as usize;
                        let n = r.u32() as usize;
                        let data = r.bytes(16 * n);
                        follower.scan(path, data, &mut split.rest);
                    }
                    rec::KICK_END => follower.end_kick(),
                    rec::STATE | rec::BLOCK | rec::T_STOP => {
                        if at[0] == rec::STATE {
                            let n = r.u32() as usize;
                            r.bytes(n);
                        } else if at[0] == rec::BLOCK {
                            r.bytes(1 + BLOCK_LEN);
                        }
                        split.rest.put(&at[..at.len() - r.0.len()]);
                        split.rest.run = None;
                        if split.whole {
                            // The GIF data before it, copied after all.
                            split.whole = false;
                            split.gs.extend_from_slice(&self.records[..done]);
                        }
                        continue;
                    }
                    t => panic!("VU1 engine: unknown record {t}"),
                }
                if !split.whole {
                    split.gs.extend_from_slice(&at[..at.len() - r.0.len()]);
                }
            }
            return &split.rest.buf;
        }
        &self.records
    }
}

/// A way for VU1's GIF data to the thread that draws, without passing by the
/// EE's (`Thread::direct`): batches numbered from 1. One for as long as that
/// thread lives: VU1 threads that follow each other (a state loaded) go on
/// counting, as what the last one made may not be drawn yet.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone)]
pub struct ToGs {
    to: std::sync::mpsc::Sender<(u32, Vec<u8>)>,
    sent: std::sync::Arc<std::sync::atomic::AtomicU32>,
}

/// Instead of a batch's number: VU1's thread panicked, whoever waits for its
/// data must not wait on.
#[cfg(not(target_arch = "wasm32"))]
const FAILED: u32 = u32::MAX;

#[cfg(not(target_arch = "wasm32"))]
struct TellFailed(Option<std::sync::mpsc::Sender<(u32, Vec<u8>)>>);

#[cfg(not(target_arch = "wasm32"))]
impl Drop for TellFailed {
    fn drop(&mut self) {
        if let Some(to) = self.0.take().filter(|_| std::thread::panicking()) {
            let _ = to.send((FAILED, Vec::new()));
        }
    }
}

/// The end of a `ToGs` where it is drawn.
#[cfg(not(target_arch = "wasm32"))]
pub struct FromVu1 {
    from: std::sync::mpsc::Receiver<(u32, Vec<u8>)>,
    /// The last batch taken or dropped.
    last: u32,
}

#[cfg(not(target_arch = "wasm32"))]
impl ToGs {
    pub fn new() -> (Self, FromVu1) {
        let (to, from) = std::sync::mpsc::channel();
        let sent = std::sync::Arc::default();
        (Self { to, sent }, FromVu1 { from, last: 0 })
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl FromVu1 {
    /// The data of batches `first` to `upto` (`replay_forwarded`'s `vu1`),
    /// those before `first` dropped; waits for them.
    pub fn take(&mut self, first: u32, upto: u32) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        while self.last < upto {
            let (n, data) = self.from.recv().map_err(|_| "VU1's thread stopped")?;
            if n == FAILED {
                return Err("VU1's thread failed".into());
            }
            self.last = n;
            if n < first {
                continue;
            }
            if out.is_empty() {
                out = data;
            } else {
                out.extend_from_slice(&data);
            }
        }
        Ok(out)
    }
}

/// VU1 in a thread of its own.
#[cfg(not(target_arch = "wasm32"))]
pub struct Thread {
    to: std::sync::mpsc::Sender<Vec<u8>>,
    from: std::sync::mpsc::Receiver<Vec<u8>>,
    /// Batches sent, and those whose records came back (counted on from the
    /// `ToGs`'s).
    sent: u32,
    run: u32,
    /// Records come back, not given yet.
    held: Vec<u8>,
    /// With it: the batches placed in the GIF's stream (`place`), and those
    /// sent as of the last calls to `catch_up`, the oldest first.
    direct: Option<ToGs>,
    given: u32,
    before: [u32; BEHIND],
}

#[cfg(not(target_arch = "wasm32"))]
impl Thread {
    pub fn spawn() -> Self {
        Self::spawn_with(None, |_| {})
    }

    /// As `spawn`, `set_up` seeing the engine first, on its thread (to
    /// give its VU a compiler); with `direct`, VU1's GIF data goes there.
    pub fn spawn_with(direct: Option<ToGs>, set_up: impl FnOnce(&mut Vu1Engine) + Send + 'static) -> Self {
        let (to, batches) = std::sync::mpsc::channel::<Vec<u8>>();
        let (records, from) = std::sync::mpsc::channel();
        let first = direct
            .as_ref()
            .map_or(0, |d| d.sent.load(std::sync::atomic::Ordering::Relaxed));
        let drawn = direct.as_ref().map(|d| d.to.clone());
        std::thread::Builder::new()
            .name("vu1".into())
            .spawn(move || {
                // (On the heap: natively compiled code reaches nothing else.)
                let _failed = TellFailed(drawn.clone());
                let mut engine = Box::<Vu1Engine>::default();
                engine.set_split(drawn.is_some());
                set_up(&mut engine);
                for (n, batch) in (first + 1..).zip(batches) {
                    let rest = engine.process(&batch);
                    // Before the records: a batch that is done can be drawn.
                    // (Gone, when nothing is drawn any more.)
                    if let Some(d) = &drawn {
                        let _ = d.send((n, engine.gs_data().to_vec()));
                    }
                    if records.send(rest).is_err() {
                        break;
                    }
                }
            })
            .expect("starting VU1's thread");
        Self {
            to,
            from,
            sent: first,
            run: first,
            held: Vec::new(),
            direct,
            given: first,
            before: [first; BEHIND],
        }
    }

    /// Waits for the batches up to `upto` to have run.
    fn receive(&mut self, upto: u32) {
        while self.run < upto {
            let records = self.from.recv().expect("VU1's thread stopped");
            if self.held.is_empty() {
                self.held = records;
            } else {
                self.held.extend_from_slice(&records);
            }
            self.run += 1;
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Vu1Backend for Thread {
    fn send(&mut self, batch: &mut Vec<u8>) {
        let room = Vec::with_capacity(batch.len());
        self.to
            .send(std::mem::replace(batch, room))
            .expect("VU1's thread stopped");
        self.sent += 1;
        if let Some(d) = &self.direct {
            d.sent.store(self.sent, std::sync::atomic::Ordering::Relaxed);
        }
    }

    fn wait(&mut self) -> Vec<u8> {
        self.receive(self.sent);
        let mut records = std::mem::take(&mut self.held);
        if let Some((first, upto)) = self.place() {
            mark_vu1(&mut records, first, upto);
        }
        records
    }

    fn places(&self) -> bool {
        self.direct.is_some()
    }

    fn place(&mut self) -> Option<(u32, u32)> {
        let first = self.given + 1;
        self.given = self.sent;
        (self.places() && first <= self.sent).then_some((first, self.sent))
    }

    fn catch_up(&mut self) {
        let upto = self.before[0];
        self.before.rotate_left(1);
        self.before[BEHIND - 1] = self.sent;
        self.receive(upto);
    }

    fn dropped(&mut self) {
        self.given = self.sent;
    }
}

/// How many vertical blanks VU1 may be behind the EE (`Vu1Backend::catch_up`):
/// a game drawing every other field sends its work in one, and goes through
/// the next in no time.
pub const BEHIND: usize = 2;

/// Vertical blanks VU1's work goes past without being waited for, in a row
/// (`Vu1Queue::pass_blank`): its records do not pile up, and a signal VU1
/// made unforeseen (`Vu1Queue::may_signal`) is not late for long.
const BLANKS: u32 = 32;

/// Why the queue ran.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// The EE or a DMA reads or writes VU1's memory.
    VuMemory,
    /// The GIF's registers, or its path 3 (DMA, FIFO).
    Gif,
    /// The GS's privileged registers.
    Gs,
    VBlank,
    /// A save state (`Ps2::settle`).
    Save,
    /// VU1's T bits interrupt the EE (FBRST's TE1): its work runs each
    /// slice, its interrupt then.
    TBit,
    /// SIGNAL or FINISH unmasked, and the work queued may write them.
    Signal,
}

impl Why {
    pub const COUNT: usize = 7;
}

/// Counters, for diagnostics: what a VU1 beside the EE could take on.
#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    /// Operations queued, programs among them.
    pub ops: u64,
    pub starts: u64,
    /// Syncs that ran something, by reason (`Why` order).
    pub syncs: [u64; Why::COUNT],
    /// EE cycles between the oldest queued operation and its sync, summed:
    /// the time VU1's work could have run beside the EE.
    pub window: u64,
    /// Bytes queued, and batches sent to a backend.
    pub bytes: u64,
    pub batches: u64,
    /// Time the syncs took (natively; nanoseconds), and the part spent
    /// replaying records, for diagnostics.
    pub sync_ns: u64,
    pub replay_ns: u64,
}

/// What work done early (`Why::Save`) did that the EE sees: kept from it
/// until the sync that would have run that work (`Vu1Queue::held`). Kya
/// waits for each frame's FINISH: told at a frame's end, not at the next
/// vertical blank, its memory differs a frame later.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Held {
    /// The GS's CSR events set, its SIGLBLID when written, its interrupt.
    csr: u64,
    siglblid: Option<u64>,
    irq: bool,
    /// The records wrote them (`Vu1Queue::unforeseen`).
    signals: bool,
}

impl Held {
    /// Tells the GS's registers, once.
    fn tell(&mut self, gs: &mut Gs) {
        gs.privileged.csr |= std::mem::take(&mut self.csr);
        if let Some(v) = self.siglblid.take() {
            gs.privileged.siglblid = v;
        }
        gs.irq |= std::mem::take(&mut self.irq);
    }
}

/// What a save state keeps of the queue, its work done (`Vu1Queue::told`).
#[derive(Clone, Copy, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Told {
    held: Option<Held>,
    t_stopped: bool,
    signal_data: bool,
    unforeseen: bool,
    direct_signals: bool,
    vu_signals: bool,
    unseen: bool,
}

pub struct Vu1Queue {
    /// Work was done early, and the EE is still to see it.
    held: Option<Held>,
    /// VIF1 or the EE gave VU1 something since the EE last saw what its
    /// work did (a sync, or `signal`). Known alike wherever VU1 runs, when
    /// `is_empty` is not: here, a program is queued once it sends the GIF
    /// something.
    unseen: bool,
    /// With a backend: path 2's packets, followed in DIRECT's data as the
    /// engine's GIF does, and the GS's SIGNAL, FINISH and LABEL written there
    /// since the last sync: those not written yet here, and how many were
    /// (`signal`). Its `memory_unchanged` tells whether the work since the
    /// last sync may write GS memory: path 2 does, or a program ran.
    path2: Gif,
    signals: Vec<(u8, u64)>,
    signaled: usize,
    /// A T bit ended a VU1 program in what the last syncs replayed
    /// (`rec::T_STOP`): VU1's interrupt, for the bus to raise.
    pub t_stopped: bool,
    /// VU1's T bits may stop it (TE1): what it writes may come later than it
    /// was queued, so the GS's signals are not told ahead (`signal`).
    t_bits: bool,
    /// UNPACK's data queued since the last sync may have VU1 write them
    /// (see `may_signal`); and whether it once did without.
    signal_data: bool,
    unforeseen: bool,
    /// DIRECT's data queued since the last sync writes SIGNAL; VU1's
    /// programs once did (`Bus::sync_vu1` sees it in CSR).
    /// Known alike with a backend or without (`signal_queued`).
    direct_signals: bool,
    pub vu_signals: bool,
    /// DIRECT's data queued since the last sync writes any of the three.
    path2_signals: bool,
    /// With a backend: the operations not sent yet, encoded.
    ops: Stream,
    backend: Option<Box<dyn Vu1Backend>>,
    /// Batches sent whose records were not replayed yet.
    sent: bool,
    /// Vertical blanks since the last sync (`pass_blank`).
    blanks: u32,
    /// The engine ran something since VU1's state was last brought back
    /// (the bus's copy is behind).
    behind: bool,
    /// Behind, the blocks of VU1's memory (`BLOCK_LEN`) brought over since
    /// it was given anything, a bit each; and the one the EE reads now.
    known: u32,
    wanted: Option<u8>,
    /// Something but the EE's own writes (`poke`) was queued since the last
    /// sync: without, there is nothing to wait for, the bus's copy has them.
    work: bool,
    /// The blocks the EE read since it last gave VU1 something; those it
    /// read the time before, asked for ahead (`ask`), and those on their way
    /// with nothing queued behind. The Sims reads the same two after each of
    /// its programs.
    read: u32,
    usual: u32,
    coming: u32,
    /// Without a backend, VU1 runs at once, on the bus's VU1; its GIF
    /// output waits for the sync all the same, recorded by this GIF (as an
    /// engine's), which never writes this GS.
    gif: Gif,
    gs: Box<Gs>,
    /// The bus's time (EE cycles), and when the oldest queued op came.
    pub now: u64,
    since: u64,
    pub stats: Stats,
}

impl Default for Vu1Queue {
    fn default() -> Self {
        let mut gif = Gif::default();
        gif.capture = Some(Stream::default());
        Self {
            held: None,
            unseen: false,
            ops: Stream::default(),
            backend: None,
            sent: false,
            blanks: 0,
            behind: false,
            known: 0,
            wanted: None,
            work: false,
            read: 0,
            usual: 0,
            coming: 0,
            path2: Gif::default(),
            signals: Vec::new(),
            signaled: 0,
            t_stopped: false,
            t_bits: false,
            signal_data: false,
            direct_signals: false,
            vu_signals: false,
            path2_signals: false,
            unforeseen: false,
            gif,
            gs: Box::default(),
            now: 0,
            since: 0,
            stats: Stats::default(),
        }
    }
}

/// What VIF1 and the EE ask of VU1, through the queue (`Vu1Queue::feed`).
pub struct Feed<'a> {
    q: &'a mut Vu1Queue,
    vu: &'a mut Vu,
}

impl Vu1Queue {
    /// Starts an operation.
    fn begin(&mut self) {
        if self.is_empty() {
            self.since = self.now;
        }
        self.stats.ops += 1;
        self.behind = true;
        self.work = true;
        self.known = 0;
        self.coming = 0;
        // (Many: not a habit, but all of it copied once.)
        if (1..=4).contains(&self.read.count_ones()) {
            self.usual = self.read;
        }
        self.read = 0;
    }

    /// Asks for the blocks of VU1's memory in `blocks` not here yet, after
    /// what is queued.
    fn ask(&mut self, blocks: u32) {
        let mut left = blocks & !(self.known | self.coming);
        self.coming |= left;
        while left != 0 {
            self.ops.tag(op::PEEK);
            self.ops.put(&[left.trailing_zeros() as u8]);
            left &= left - 1;
        }
    }

    /// Ends one: with a backend, a long batch goes.
    fn end(&mut self) {
        if self.ops.buf.len() >= BATCH {
            self.send();
        }
    }

    fn send(&mut self) {
        if let Some(b) = self.backend.as_mut()
            && !self.ops.is_empty()
        {
            let mut batch = self.ops.take();
            self.stats.bytes += batch.len() as u64;
            self.stats.batches += 1;
            b.send(&mut batch);
            self.ops.reuse(batch);
            self.sent = true;
        }
    }

    /// Starts VU1's worker on what is queued, without waiting for it
    /// (`Bus::advance`'s late signals).
    pub fn start(&mut self) {
        if self.backend.is_some() && self.work && !self.ops.is_empty() {
            self.ask(self.usual);
        }
        self.send();
    }

    fn recorded(&self) -> bool {
        self.gif.capture.as_ref().is_some_and(|c| !c.is_empty())
    }

    pub fn is_empty(&self) -> bool {
        self.ops.is_empty() && !self.sent && !self.recorded()
    }

    /// Whether a sync has nothing to wait for: nothing is queued, or only the
    /// EE's own writes, which its copy of VU1's memory has.
    fn idle(&self) -> bool {
        self.is_empty() || self.backend.is_some() && !self.work
    }

    /// Whether the EE has something to see at the next sync: work queued, or
    /// done early.
    pub fn pending(&self) -> bool {
        self.held.is_some() || !self.idle()
    }

    /// Whether VU1 was given something the EE saw nothing of yet, the same
    /// wherever VU1 runs.
    pub fn unseen(&self) -> bool {
        self.unseen
    }

    /// For a save state, after `Why::Save`'s run: what the EE is still to
    /// see, and what is known of the game's signals.
    pub fn told(&self) -> Told {
        Told {
            held: self.held,
            t_stopped: self.t_stopped,
            signal_data: self.signal_data,
            unforeseen: self.unforeseen,
            direct_signals: self.direct_signals,
            vu_signals: self.vu_signals,
            unseen: self.unseen,
        }
    }

    pub fn set_told(&mut self, t: Told) {
        self.held = t.held;
        self.t_stopped = t.t_stopped;
        self.signal_data = t.signal_data;
        self.unforeseen = t.unforeseen;
        self.direct_signals = t.direct_signals;
        self.vu_signals = t.vu_signals;
        self.unseen = t.unseen;
    }

    pub fn remote(&self) -> bool {
        self.backend.is_some()
    }

    /// VU1 (the bus's), fed through the queue.
    pub fn feed<'a>(&'a mut self, vu: &'a mut Vu) -> Feed<'a> {
        Feed { q: self, vu }
    }

    /// VIF1's words: to `vif`, acting on VU1 (`vu`) here or, with VU1
    /// elsewhere, to the engine's VIF1 too (`vif` then keeps only its
    /// registers and counts).
    /// Stalled by a code's IRQ bit, `vif` keeps the words it did not take
    /// (`Vif::held`); the engine gets only those it took (its feed here
    /// queues nothing then: the order is the same).
    pub fn vif1(&mut self, vif: &mut Vif, vu: &mut Vu, words: &[u32]) {
        let took = if vif.stalled {
            0
        } else {
            vif.write(words, &mut self.feed(vu))
        };
        vif.held.extend_from_slice(&words[took..]);
        self.unseen |= took > 0;
        if self.backend.is_some() && took > 0 {
            self.vif_words(&words[..took]);
        }
    }

    /// `vif1`'s words a piece at a time: `vif` takes them, and those it took
    /// go to the engine in one go, later (`vif1_taken`), before anything else
    /// is queued. How many it took; the caller keeps the rest (`Vif::held`).
    pub fn vif1_part(&mut self, vif: &mut Vif, vu: &mut Vu, words: &[u32]) -> usize {
        let took = vif.write(words, &mut self.feed(vu));
        self.unseen |= took > 0;
        took
    }

    pub fn vif1_taken(&mut self, words: &[u32]) {
        if self.backend.is_some() && !words.is_empty() {
            self.vif_words(words);
        }
    }

    /// Words for the engine's VIF1.
    fn vif_words(&mut self, words: &[u32]) {
        self.begin();
        self.ops.align(op::VIF);
        self.ops.elements(op::VIF, 0, 0, 0, &[], words.len() as u32);
        // (Little-endian here as everywhere this runs.)
        if words.len() <= 40 {
            // In pieces of known sizes: Firefox copies the others by a call
            // out of WebAssembly, far longer than the copy.
            let (fours, rest) = words.as_chunks::<4>();
            for q in fours {
                self.ops.put(&bytemuck::cast::<[u32; 4], [u8; 16]>(*q));
            }
            for w in rest {
                self.ops.put(&w.to_le_bytes());
            }
        } else {
            self.ops.put(bytemuck::cast_slice(words));
        }
        self.end();
    }

    /// Runs VU1 on `backend` from now on (None: here), from the state of
    /// `vu` and `gif`. Nothing may be queued (after a sync).
    pub fn set_backend(&mut self, backend: Option<Box<dyn Vu1Backend>>, vu: &Vu, gif: &Gif, vif: &Vif) {
        assert!(self.is_empty(), "VU1's queue changes hands after a sync");
        self.backend = backend;
        self.load(vu, gif, vif);
    }

    /// Takes the backend away, dropping what is queued (a state loaded:
    /// the new machine's queue gets it).
    pub fn take_backend(&mut self) -> Option<Box<dyn Vu1Backend>> {
        if let Some(c) = self.gif.capture.as_mut() {
            c.take();
        }
        let mut b = self.backend.take()?;
        if self.sent {
            b.wait();
            b.dropped();
        }
        self.ops.take();
        self.sent = false;
        self.work = false;
        self.coming = 0;
        self.signals.clear();
        self.signaled = 0;
        Some(b)
    }

    /// The EE side's VU1 and GIF, now theirs (a state loaded): for the
    /// engine, or for the GIF recording here.
    pub fn load(&mut self, vu: &Vu, gif: &Gif, vif: &Vif) {
        self.t_bits = vu.t_enabled;
        self.path2 = gif.follower();
        if self.backend.is_none() {
            let capture = self.gif.capture.take();
            self.gif = gif.clone();
            self.gif.capture = capture;
            self.gif.set_forward(false);
            return;
        }
        let state = postcard::to_stdvec(&(vu, gif, vif, &vu.after_t)).expect("serialising to memory cannot fail");
        if self.is_empty() {
            self.since = self.now;
        }
        self.ops.sized(op::LOAD, &state);
        self.ops.tag(op::QPOS);
        self.ops.put(&[vif.qpos]);
        self.ops.tag(op::TE);
        self.ops.put(&[u8::from(vu.t_enabled)]);
        self.ops.tag(op::EXACT);
        self.ops
            .put(&[u8::from(vu.exact_adds) | u8::from(vu.exact_divider) << 1]);
        self.work = true;
        self.behind = false;
        self.coming = 0;
        self.end();
    }

    /// A DMA tag's VIF words come next, the second half of its quadword:
    /// VIF1's place there (`Vif::qpos`), here and in the engine's VIF1.
    /// (Behind words held by a stall: left as it is.)
    pub fn vif1_tag(&mut self, vif: &mut Vif) {
        if !vif.held.is_empty() || vif.qpos == 2 {
            return;
        }
        // Usually nothing is under way, and the list at a quadword's start:
        // NOPs for the first half say the same, and VIF1's words stay in
        // one run (Nightfire has 12,000 tags a frame).
        if self.backend.is_some() && vif.at_start() {
            vif.qpos = 2;
            self.vif_words(&[0; 2]);
            return;
        }
        vif.qpos = 2;
        if self.backend.is_some() {
            self.begin();
            self.ops.tag(op::QPOS);
            self.ops.put(&[2]);
            self.end();
        }
    }

    /// The EE reads VU1's memory, at `at` in its window (micro memory, then
    /// data): what is queued runs first, and a copy behind VU1's gets the
    /// block there.
    pub fn read_memory(&mut self, at: u32, vu: &mut Vu, gif: &mut Gif, gs: &mut Gs) {
        let n = (at as usize / BLOCK_LEN) as u8;
        self.read |= 1 << n;
        self.wanted = (self.behind && self.known >> n & 1 == 0).then_some(n);
        self.run(vu, gif, gs, Why::VuMemory);
        self.wanted = None;
    }

    /// The EE side wrote VU1's memory (`at`: in its window, micro memory
    /// then data), after a sync: the engine's copy too.
    pub fn poke(&mut self, at: u32, bytes: &[u8]) {
        if self.backend.is_none() {
            return;
        }
        if self.is_empty() {
            self.since = self.now;
        }
        self.ops.tag(op::POKE);
        self.ops.put(&at.to_le_bytes());
        self.ops.buf.push(bytes.len() as u8);
        self.ops.put(bytes);
        self.end();
    }

    /// Without a backend: VU1, acting at once, its GIF recording.
    fn here<'a>(&'a mut self, vu: &'a mut Vu) -> Direct<'a> {
        Direct {
            vu,
            gif: &mut self.gif,
            gs: &mut self.gs,
        }
    }

    /// Runs what is queued, in order: with a backend, waits for it, and
    /// brings VU1's state back into `vu` when it is wanted (VU1's memory
    /// read or written, a save); then gives what VU1 sent the GIF to `gif`
    /// and `gs`. For a save (`Why::Save`), what the EE would see of it
    /// waits for the next run (`Held`): saving changes nothing for the game.
    pub fn run(&mut self, vu: &mut Vu, gif: &mut Gif, gs: &mut Gs, why: Why) {
        if why == Why::Save {
            if self.is_empty() {
                self.run_queued(vu, gif, gs, why);
                return;
            }
            let (csr, siglblid) = (gs.privileged.csr, gs.privileged.siglblid);
            let irq = std::mem::take(&mut gs.irq);
            let mut held = self.held.take().unwrap_or_default();
            // (On what an earlier save's work left.)
            held.tell(gs);
            held.signals |= self.run_queued(vu, gif, gs, why);
            let p = &mut gs.privileged;
            held.csr = p.csr & !csr;
            held.siglblid = (p.siglblid != siglblid).then_some(p.siglblid);
            held.irq = std::mem::replace(&mut gs.irq, irq);
            (p.csr, p.siglblid) = (csr, siglblid);
            // (Nothing left to see: as after a sync.)
            if self.unseen || held != Held::default() {
                self.held = Some(held);
            }
            return;
        }
        self.unseen = false;
        let held = self.held.take();
        let early = held.is_some_and(|mut h| {
            h.tell(gs);
            h.signals
        });
        if held.is_none() && self.idle() {
            self.run_queued(vu, gif, gs, why);
            return;
        }
        let signals = self.run_queued(vu, gif, gs, why) | early;
        self.path2_signals = false;
        self.blanks = 0;
        self.unforeseen |= signals && !self.signal_data;
        self.signal_data = false;
        self.direct_signals = false;
    }

    /// `run`'s work; whether VU1's data wrote the GS's SIGNAL, FINISH or
    /// LABEL. (Records of whole GIF data do not say which path's did: then
    /// VU1's when path 2 had none, so that this is learnt wherever VU1
    /// runs, and a state tells the machine it is given to.)
    fn run_queued(&mut self, vu: &mut Vu, gif: &mut Gif, gs: &mut Gs, why: Why) -> bool {
        const EVENTS: u64 = 3;
        let csr = gs.privileged.csr;
        let signals = self.run_records(vu, gif, gs, why);
        signals || (!self.path2_signals && gs.privileged.csr & !csr & EVENTS != 0)
    }

    fn run_records(&mut self, vu: &mut Vu, gif: &mut Gif, gs: &mut Gs, why: Why) -> bool {
        let report = self.backend.is_some() && self.behind && why == Why::Save;
        let wanted = self.wanted.take().filter(|_| self.backend.is_some());
        if (self.is_empty() || why != Why::Save && self.idle()) && !report && wanted.is_none() {
            return false;
        }
        self.stats.syncs[why as usize] += 1;
        self.stats.window += self.now - self.since;
        #[cfg(not(target_arch = "wasm32"))]
        let started = std::time::Instant::now();
        let records = match self.backend.as_mut() {
            None => self.gif.capture.as_mut().map(Stream::take).unwrap_or_default(),
            Some(_) => {
                if report {
                    self.ops.tag(op::REPORT);
                    self.behind = false;
                }
                if let Some(n) = wanted {
                    self.ask(1 << n | self.usual);
                }
                self.known |= std::mem::take(&mut self.coming);
                self.send();
                self.sent = false;
                self.backend.as_mut().expect("a backend").wait()
            }
        };
        #[cfg(not(target_arch = "wasm32"))]
        let replaying = std::time::Instant::now();
        let (signals, t_stop) = replay(
            &records,
            vu,
            gif,
            gs,
            std::mem::take(&mut self.signaled),
            self.path2.memory_unchanged,
        );
        self.path2.memory_unchanged = true;
        self.work = false;
        self.t_stopped |= t_stop;
        self.signals.clear();
        // The buffer, for the next ones.
        if self.backend.is_none()
            && let Some(c) = self.gif.capture.as_mut()
        {
            c.reuse(records);
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.stats.replay_ns += replaying.elapsed().as_nanos() as u64;
            self.stats.sync_ns += started.elapsed().as_nanos() as u64;
        }
        signals
    }

    /// Whether VU1's programs since the last sync may have the GIF write the
    /// GS's SIGNAL, FINISH or LABEL (path 1; `signal` does path 2's): the
    /// quadword doing it (A+D: the data, then the register's number) comes
    /// through VIF1, so it is in what was queued; unless VU1 makes it, or
    /// keeps it from before: once seen, always expected.
    pub fn may_signal(&self) -> bool {
        self.signal_data || self.unforeseen || self.vu_signals || self.t_bits
    }

    /// Whether the work queued may write the GS's SIGNAL: its DIRECT data
    /// does, or VU1's programs did before. The same with a backend or
    /// without, one that places (`signal`) or not: what syncs on it
    /// (`Bus::advance`) does at the same points, whoever draws.
    pub fn signal_queued(&self) -> bool {
        (self.direct_signals || self.vu_signals) && self.unseen
    }

    /// What the EE could see of the work queued, without waiting for it: the
    /// GS's SIGNAL, FINISH and LABEL written by path 2's data, which came
    /// through here. False, nothing done: VU1 may write them too (or its
    /// data does not go to the GS directly), and the caller runs the queue.
    pub fn signal(&mut self, gs: &mut Gs) -> bool {
        if self.may_signal() || !self.backend.as_ref().is_some_and(|b| b.places()) {
            return false;
        }
        if let Some(mut h) = self.held.take() {
            h.tell(gs);
        }
        self.direct_signals = false;
        self.unseen = false;
        self.signaled += self.signals.len();
        for (r, v) in self.signals.drain(..) {
            gs.write_reg(r, v);
        }
        true
    }

    /// Whether path 2's data queued writes a transfer's registers, not
    /// written yet here (`signal`): path 3's must not go before them.
    pub fn transfer_queued(&self) -> bool {
        use crate::gs::reg::{BITBLTBUF, TRXDIR};
        self.signals.iter().any(|&(r, _)| (BITBLTBUF..=TRXDIR).contains(&r))
    }

    /// What comes next on the GIF's path 3 goes after what is queued:
    /// where the GS gets VU1's data directly, only its place is needed, not
    /// its end. Else (false), the caller runs it.
    pub fn place(&mut self, gif: &mut Gif) -> bool {
        if !self.backend.as_ref().is_some_and(|b| b.places()) {
            return false;
        }
        self.send();
        if let Some((first, upto)) = self.backend.as_mut().and_then(|b| b.place()) {
            gif.forward_vu1(first, upto, self.path2.memory_unchanged);
            self.path2.memory_unchanged = true;
        }
        true
    }

    /// At a vertical blank: what is queued is sent, and placed in the GIF's
    /// stream (`place`); only the work of `BEHIND` vertical blanks before
    /// is waited for, so that VU1 runs beside the EE all along. Else (false),
    /// the caller runs it.
    pub fn pass_blank(&mut self, gif: &mut Gif) -> bool {
        if self.blanks >= BLANKS || !self.place(gif) {
            return false;
        }
        self.blanks += 1;
        if let Some(b) = self.backend.as_mut() {
            b.catch_up();
        }
        true
    }

    fn enc_start(&mut self, pc: Option<u32>, itop: Option<u16>, top: Option<u16>) {
        self.begin();
        self.ops.tag(op::START);
        self.ops
            .buf
            .push(u8::from(pc.is_some()) | u8::from(itop.is_some()) << 1 | u8::from(top.is_some()) << 2);
        if let Some(pc) = pc {
            self.ops.put(&pc.to_le_bytes());
        }
        if let Some(itop) = itop {
            self.ops.put(&itop.to_le_bytes());
        }
        if let Some(top) = top {
            self.ops.put(&top.to_le_bytes());
        }
        self.end();
    }
}

impl Feed<'_> {
    /// The EE starts a program (CMSAR1).
    pub fn start_at(&mut self, pc: u32) {
        self.q.stats.starts += 1;
        self.q.unseen = true;
        self.q.path2.memory_unchanged = false;
        if self.q.backend.is_some() {
            self.q.enc_start(Some(pc), None, None);
        } else {
            self.q.begin();
            self.q.here(self.vu).start_at(pc);
        }
    }

    /// Whether VU1 adds, and divides, as the console does
    /// (`Vu::exact_adds`, `Vu::exact_divider`).
    pub fn exact(&mut self, adds: bool, divider: bool) {
        (self.vu.exact_adds, self.vu.exact_divider) = (adds, divider);
        if self.q.backend.is_some() {
            self.q.begin();
            self.q.ops.tag(op::EXACT);
            self.q.ops.put(&[u8::from(adds) | u8::from(divider) << 1]);
            self.q.end();
        }
    }

    /// FBRST: TE1, whether VU1's T bits end its programs and interrupt.
    pub fn t_enable(&mut self, on: bool) {
        self.vu.t_enabled = on;
        self.q.t_bits = on;
        if self.q.backend.is_some() {
            self.q.begin();
            self.q.ops.tag(op::TE);
            self.q.ops.put(&[u8::from(on)]);
            self.q.end();
        }
    }

    /// FBRST: VU1 reset.
    pub fn reset(&mut self) {
        self.q.begin();
        if self.q.backend.is_some() {
            self.q.ops.tag(op::RESET);
            self.q.end();
        } else {
            self.q.here(self.vu).reset();
        }
    }
}

impl VuSink for Feed<'_> {
    // With VU1 elsewhere, VIF1's words went there (`Vu1Queue::vif1`): its
    // VIF1 does these.

    fn write_lanes(&mut self, qaddr: u32, lanes: [Option<u32>; 4]) {
        if self.q.backend.is_none() {
            self.q.begin();
            self.q.here(self.vu).write_lanes(qaddr, lanes);
        }
    }

    fn write_micro(&mut self, at: u32, word: u32) {
        if self.q.backend.is_none() {
            self.q.begin();
            self.q.here(self.vu).write_micro(at, word);
        }
    }

    fn data(&mut self) -> Option<&mut [u8]> {
        if self.q.backend.is_none() {
            self.q.begin();
            self.vu.after_t.is_none().then_some(&mut self.vu.data)
        } else {
            None
        }
    }

    fn values(&self) -> bool {
        self.q.backend.is_none()
    }

    fn micro_len(&self) -> u32 {
        MICRO
    }

    // Path 3 goes between the queued work before the MSKPATH3 lifting its
    // mask and what comes after (`Bus::vif1`).
    fn stops_for_path3(&self) -> bool {
        true
    }

    fn start(&mut self, pc: Option<u32>, itop: u16, top: Option<u16>) {
        self.q.stats.starts += 1;
        self.q.path2.memory_unchanged = false;
        if self.q.backend.is_none() {
            self.q.begin();
            self.q.here(self.vu).start(pc, itop, top);
        }
    }

    fn direct(&mut self, q: u128) {
        if self.q.backend.is_none() {
            let words = std::array::from_fn::<u32, 4, _>(|k| (q >> (32 * k)) as u32);
            let seen = &mut self.q.direct_signals;
            let any = &mut self.q.path2_signals;
            self.q.path2.follow_words(1, &words, &mut |r, _| {
                *seen |= r == 0x60;
                *any |= matches!(r, 0x60..=0x62);
            });
            self.q.begin();
            self.q.here(self.vu).direct(q);
        } else {
            self.direct_run(&std::array::from_fn::<u32, 4, _>(|k| (q >> (32 * k)) as u32));
        }
    }

    fn direct_run(&mut self, words: &[u32]) {
        if self.q.backend.is_none() {
            for q in words.as_chunks::<4>().0 {
                self.direct(q.iter().rev().fold(0u128, |a, &x| a << 32 | u128::from(x)));
            }
        } else {
            let signals = &mut self.q.signals;
            let seen = &mut self.q.direct_signals;
            let any = &mut self.q.path2_signals;
            self.q.path2.follow_words(1, words, &mut |r, v| {
                *seen |= r == 0x60;
                *any |= matches!(r, 0x60..=0x62);
                signals.push((r, v));
            });
        }
    }

    fn unpacked(&mut self, words: &[u32], range: std::ops::Range<usize>, third: Third) {
        if !self.q.signal_data {
            self.q.signal_data = match third {
                // (What follows not there yet: it may be.)
                Third::At(first) => third_signals(words, first..range.end),
                Third::Any => signal_data(words, range),
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOP: u32 = 0x2FF;
    const LNOP: u32 = 0x8000_033C;
    const E: u32 = 1 << 30;

    fn code(cmd: u32, num: u32, imm: u32) -> u32 {
        (cmd << 24) | (num << 16) | imm
    }

    #[test]
    fn third_words_are_scanned_whole() {
        let mut seed = 5u32;
        let mut rand = move |n: u32| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) % n
        };
        let mut found = 0;
        for _ in 0..20_000 {
            let words: Vec<u32> = (0..rand(80))
                .map(|_| if rand(8) == 0 { 0x5F + rand(5) } else { rand(3) / 2 })
                .collect();
            let end = rand(words.len() as u32 + 1) as usize;
            let first = rand(end as u32 + 4) as usize;
            let plain = (first..end)
                .step_by(4)
                .any(|k| matches!(words[k], 0x60..=0x62) && words.get(k + 1).is_none_or(|&w| w == 0));
            assert_eq!(third_signals(&words, first..end), plain, "{first}..{end} of {words:x?}");
            found += u32::from(plain);
        }
        assert!((1_000..18_000).contains(&found), "{found}");
    }

    #[test]
    fn signals_are_told_from_values() {
        let has = |words: &[u32]| signal_data(words, 0..words.len());
        // A tag (A+D), TEX1_1's value 0x60, then XYZ2's.
        let tex1 = [0x8002, 0x1000_0000, 0xE, 0, 0x60, 0, 0x14, 0, 7, 0, 5, 0];
        assert!(!has(&tex1));
        // FINISH, whatever its value; at the end of what came, or its
        // value or what follows not there yet.
        let finish = [0x8001, 0x1000_0000, 0xE, 0, 0x61, 0, 0x61, 0];
        assert!(has(&finish));
        assert!(has(&finish[..7]) && has(&finish[6..]));
        assert!(has(&[0x8001, 0x1000_0000, 0xE, 0, 0, 0, 0x61, 0, 0x14, 0]));
        assert!(has(&[0x60, 0, 0x14, 0]));
    }

    /// VIF1 code: a program (it kicks the packet at 0x10, then the one at
    /// VI1 + 2) loaded and started, data unpacked every which way, DIRECT
    /// data.
    fn stream() -> Vec<u32> {
        let iaddiu = |it: u32, imm: u32| (0x08 << 25) | (it << 16) | imm;
        let xgkick = |is: u32| (0x40 << 25) | (is << 11) | (0x1B << 6) | 0x3C;
        let prog = [
            (NOP, iaddiu(1, 0x10)),
            (NOP, xgkick(1)),
            (NOP, iaddiu(1, 0x12)),
            (NOP, xgkick(1)),
            (NOP | E, LNOP),
            (NOP, LNOP),
        ];
        let mut w = vec![code(0x4A, prog.len() as u32, 0)];
        for (upper, lower) in prog {
            w.extend([lower, upper]);
        }
        // At 0x10 and 0x12: packets of 1 loop, EOP, packed, A+D (to
        // FINISH), as V4-32.
        let tag = [1 | (1 << 15), 1 << 28, 0xE, 0];
        let ad = [7, 0, 0x61, 0];
        w.push(code(0x01, 0, 0x0101));
        w.push(code(0x6C, 4, 0x10));
        for q in [tag, ad, tag, ad] {
            w.extend(q);
        }
        // V3-16, masked (x from the data, y the row, z the column, w kept),
        // with the row added.
        w.extend([code(0x30, 0, 0), 1, 2, 3, 4, code(0x31, 0, 0), 5, 6, 7, 8]);
        w.extend([code(0x20, 0, 0), 0b11_10_01_00, code(0x05, 0, 1)]);
        w.push(code(0x79, 3, 0x40));
        w.extend([0x0002_0001, 0x0004_0003, 0x0006_0005, 0x0008_0007, 0x000A_0009]);
        // Filling (CL 1, WL 3), accumulating into the row: V2-8.
        w.extend([code(0x01, 0, 0x0301), code(0x05, 0, 2)]);
        w.push(code(0x66, 6, 0x50));
        w.push(0x0403_0201);
        // V4-5, back to normal.
        w.extend([code(0x01, 0, 0x0101), code(0x05, 0, 0)]);
        w.push(code(0x6F, 3, 0x60));
        w.extend([0x7FFF_1234, 0x0000_8421]);
        // Run it; DIRECT.
        w.push(code(0x14, 0, 0));
        w.push(code(0x50, 0, 2));
        w.extend(tag);
        w.extend([5, 0, 0x61, 0]);
        w
    }

    fn bytes<T: serde::Serialize>(v: &T) -> Vec<u8> {
        postcard::to_stdvec(v).unwrap()
    }

    /// The same VIF1 words, acted on here and by an engine in a thread
    /// (cut at odd places), leave VU1, VIF1, the GIF and the GS the same.
    #[test]
    fn engine_matches_inline() {
        let words = stream();
        let (mut runs, mut reads) = (Vec::new(), Vec::new());
        for remote in [false, true] {
            let (mut vu, mut gif, mut gs, mut vif) = (Vu::new(1), Gif::default(), Gs::default(), Vif::new(1));
            let mut q = Vu1Queue::default();
            if remote {
                q.set_backend(Some(Box::new(Thread::spawn())), &vu, &gif, &vif);
            }
            for part in words.chunks(7) {
                q.vif1(&mut vif, &mut vu, part);
            }
            q.feed(&mut vu).start_at(0);
            q.run(&mut vu, &mut gif, &mut gs, Why::VBlank);
            // The EE side reads a word of VU1's data, writes one, reads both.
            q.read_memory(0x4000 + 0x100, &mut vu, &mut gif, &mut gs);
            let read = vu.data[0x100..0x110].to_vec();
            vu.data[0x404..0x408].copy_from_slice(&9u32.to_le_bytes());
            q.poke(0x4000 + 0x404, &9u32.to_le_bytes());
            q.read_memory(0x4000 + 0x400, &mut vu, &mut gif, &mut gs);
            reads.push((read, vu.data[0x400..0x410].to_vec()));
            for part in words.chunks(5) {
                q.vif1(&mut vif, &mut vu, part);
            }
            q.run(&mut vu, &mut gif, &mut gs, Why::Save);
            assert!(q.is_empty());
            assert_eq!(gif.qwords[0], 12, "each program kicked its two packets");
            assert_eq!(gif.qwords[1], 4);
            runs.push((vu.data.to_vec(), bytes(&vu), bytes(&gif), bytes(&gs), bytes(&vif)));
        }
        assert_eq!(reads[0], reads[1]);
        assert!(reads[0].0.iter().any(|&b| b != 0) || reads[0].1[8..].iter().any(|&b| b != 0));
        assert!(runs[0].0[0x400..0x700].iter().any(|&b| b != 0), "the unpacks wrote");
        assert_eq!(runs[0], runs[1]);
    }

    /// Batches' GIF data, by number.
    type Data = std::rc::Rc<std::cell::RefCell<Vec<(u32, Vec<u8>)>>>;

    /// An engine run here, its GIF data kept apart when split (as VU1's
    /// worker sends it to the GS worker), numbered from 1.
    struct Local {
        engine: Vu1Engine,
        records: Vec<u8>,
        data: Data,
        split: bool,
        sent: u32,
        given: u32,
    }

    impl Vu1Backend for Local {
        fn send(&mut self, batch: &mut Vec<u8>) {
            let records = self.engine.process_in_place(batch).to_vec();
            self.records.extend(records);
            self.sent += 1;
            if self.split {
                self.data.borrow_mut().push((self.sent, self.engine.gs_data().to_vec()));
            }
        }

        fn wait(&mut self) -> Vec<u8> {
            let mut records = std::mem::take(&mut self.records);
            if self.split && self.sent != self.given {
                mark_vu1(&mut records, self.given + 1, self.sent);
                self.given = self.sent;
            }
            records
        }
    }

    /// An engine that only runs when waited for, its data placed before: as
    /// VU1's worker, as late as can be.
    struct Late {
        engine: Vu1Engine,
        batches: Vec<Vec<u8>>,
        waits: std::rc::Rc<std::cell::Cell<u32>>,
    }

    impl Vu1Backend for Late {
        fn send(&mut self, batch: &mut Vec<u8>) {
            self.batches.push(std::mem::take(batch));
        }
        fn wait(&mut self) -> Vec<u8> {
            self.waits.set(self.waits.get() + 1);
            self.batches.drain(..).flat_map(|b| self.engine.process(&b)).collect()
        }
        fn places(&self) -> bool {
            true
        }
    }

    /// VU1's thread giving its data to the one that draws: what is drawn is
    /// what one console alone draws, a second thread following the first
    /// (whose last work was never placed) included.
    #[test]
    fn a_thread_gives_its_data_to_the_drawing() {
        let (mut vu, mut gif, mut gs, mut vif) = (Vu::new(1), Gif::default(), Gs::default(), Vif::new(1));
        gif.set_forward(true);
        let (to_gs, mut from_vu1) = ToGs::new();
        // DIRECT: a tag (A+D), then a register and SIGNAL.
        let direct = |id: u32| {
            let tag = [0x8002, 0x1000_0000, 0xE, 0];
            [&[code(0x50, 0, 3)][..], &tag, &[id, 0, 0x3D, 0], &[id, 0xFF, 0x60, 0]].concat()
        };
        let mut drawn = (Gif::default(), Gs::default());
        for turn in 0..3 {
            let mut q = Vu1Queue::default();
            q.set_backend(
                Some(Box::new(Thread::spawn_with(Some(to_gs.clone()), |_| {}))),
                &vu,
                &gif,
                &vif,
            );
            for k in 1..=5 {
                let id = 16 * turn + k;
                q.vif1(&mut vif, &mut vu, &direct(id));
                // Placed before it has run, or as its records come.
                if k % 2 == 0 {
                    assert!(q.pass_blank(&mut gif));
                } else {
                    q.run(&mut vu, &mut gif, &mut gs, Why::Gif);
                    assert_eq!(gs.read64(0x1080), u64::from(id));
                }
                let mut stream = Vec::new();
                gif.forward_to(&mut stream);
                let mut take = |first, upto| from_vu1.take(first, upto);
                replay_forwarded(&stream, &mut drawn.0, &mut drawn.1, &mut take, &mut |_| {}).unwrap();
                assert_eq!(drawn.1.regs[0x3D], u64::from(id), "turn {turn}, {k}");
            }
            // Sent, never placed: the thread is dropped.
            let mut b = q.take_backend().unwrap();
            b.send(&mut Vec::new());
            b.wait();
        }
    }

    /// Whoever draws does not wait for a VU1 thread that failed.
    #[test]
    fn a_failed_thread_stops_the_wait() {
        let (to_gs, mut from_vu1) = ToGs::new();
        let mut thread = Thread::spawn_with(Some(to_gs), |_| {});
        thread.send(&mut vec![0xFF]);
        assert!(from_vu1.take(1, 1).is_err());
    }

    /// Work done early for a save is seen at the next sync, not before.
    #[test]
    fn a_save_tells_the_ee_nothing() {
        let (mut vu, mut gif, mut gs, mut vif) = (Vu::new(1), Gif::default(), Gs::default(), Vif::new(1));
        let mut q = Vu1Queue::default();
        gs.privileged.imr = 0;
        // DIRECT: SIGNAL (its ID's bits as the mask has them), FINISH.
        let direct = |id: u32, mask: u32| {
            let tag = [0x8002, 0x1000_0000, 0xE, 0];
            [&[code(0x50, 0, 3)][..], &tag, &[id, mask, 0x60, 0], &[0, 0, 0x61, 0]].concat()
        };
        // Two saves, work between them: both masks count.
        for (id, mask) in [(5, 0x0F), (0x70, 0xF0)] {
            q.vif1(&mut vif, &mut vu, &direct(id, mask));
            q.run(&mut vu, &mut gif, &mut gs, Why::Save);
            assert!(q.is_empty() && q.pending() && q.signal_queued());
            assert_eq!((gs.read64(0x1000) & 3, gs.read64(0x1080), gs.irq), (0, 0, false));
        }
        // A machine given the state sees it as this one does.
        let mut other = Vu1Queue::default();
        other.set_told(q.told());
        for q in [&mut q, &mut other] {
            let mut gs = Gs::default();
            q.run(&mut vu, &mut gif, &mut gs, Why::VBlank);
            assert_eq!((gs.read64(0x1000) & 3, gs.read64(0x1080), gs.irq), (3, 0x75, true));
            assert!(!q.pending() && !q.signal_queued());
        }
    }

    /// The GS's signals in path 2's data reach the EE side without waiting for
    /// VU1, once each; those UNPACK's data may hold wait for it.
    #[test]
    fn path2_signals_do_not_wait() {
        let (mut vu, mut gif, mut gs, mut vif) = (Vu::new(1), Gif::default(), Gs::default(), Vif::new(1));
        gif.set_forward(true);
        let waits = std::rc::Rc::default();
        let mut engine = Vu1Engine::default();
        engine.set_split(true);
        let backend = Late {
            engine,
            batches: Vec::new(),
            waits: std::rc::Rc::clone(&waits),
        };
        let mut q = Vu1Queue::default();
        q.set_backend(Some(Box::new(backend)), &vu, &gif, &vif);
        // DIRECT: a tag (A+D), then SIGNAL; FINISH. In pieces of 3 words.
        let direct = |id: u32| {
            let tag = [0x8002, 0x1000_0000, 0xE, 0];
            [&[code(0x50, 0, 3)][..], &tag, &[id, 0xFF, 0x60, 0], &[0, 0, 0x61, 0]].concat()
        };
        let mut send = |q: &mut Vu1Queue, words: &[u32]| {
            for part in words.chunks(3) {
                q.vif1(&mut vif, &mut vu, part);
            }
        };
        send(&mut q, &direct(5));
        assert!(q.signal(&mut gs) && q.pass_blank(&mut gif));
        assert_eq!((gs.read64(0x1000) & 3, gs.read64(0x1080)), (3, 5));
        assert_eq!(waits.get(), 0);
        // The EE clears them: the engine's records do not set them again,
        // but for the one not seen yet.
        gs.write64(0x1000, 3);
        let mut vu = Vu::new(1);
        q.run(&mut vu, &mut gif, &mut gs, Why::Gif);
        assert_eq!((gs.read64(0x1000) & 3, waits.get()), (0, 1));
        send(&mut q, &direct(6));
        assert!(q.signal(&mut gs));
        gs.write64(0x1000, 3);
        send(&mut q, &direct(7));
        q.run(&mut vu, &mut gif, &mut gs, Why::Gif);
        assert_eq!((gs.read64(0x1000) & 3, gs.read64(0x1080)), (3, 7));
        // The same data through VU1's memory (UNPACK V4-32).
        gs.write64(0x1000, 3);
        let unpack = [&[code(0x6C, 3, 0)][..], &direct(8)[1..]].concat();
        send(&mut q, &unpack);
        assert!(!q.signal(&mut gs));
        q.run(&mut vu, &mut gif, &mut gs, Why::Gs);
        assert_eq!(gs.read64(0x1000) & 3, 0, "no program sent it");
        // Register numbers are third elements: not a value alike (TEX1's,
        // what follows its register's number not zeros), nor bytes.
        let tex1 = [0x8001, 0x1000_0000, 0xE, 0, 0x60, 0, 0x14, 0xFFFF_8044];
        send(&mut q, &[&[code(0x6C, 2, 0)][..], &tex1].concat());
        send(&mut q, &[code(0x6E, 2, 0), 0x61, 0]);
        assert!(q.signal(&mut gs));
    }

    /// A T bit ends VU1's program with FBRST's TE1 on, and its end reaches
    /// the EE side (`Vu1Queue::t_stopped`) when the queue runs: VU1 here,
    /// elsewhere, or elsewhere with its GIF data going to the GS directly.
    #[test]
    fn t_bits_reach_the_ee_side() {
        const NOP: (u32, u32) = (0x8000_033C, 0x0000_02FF);
        // MPG: a T bit, then an E bit; MSCAL 0.
        let program = |words: &mut Vec<u32>| {
            words.push(code(0x4A, 3, 0));
            for upper in [NOP.1 | 1 << 27, NOP.1 | 1 << 30, NOP.1] {
                words.extend([NOP.0, upper]);
            }
            words.push(code(0x14, 0, 0));
        };
        for mode in 0..3 {
            for te in [false, true] {
                let (mut vu, mut gif, mut gs, mut vif) = (Vu::new(1), Gif::default(), Gs::default(), Vif::new(1));
                let mut q = Vu1Queue::default();
                if mode > 0 {
                    let mut engine = Vu1Engine::default();
                    engine.set_split(mode == 2);
                    let backend = Local {
                        engine,
                        records: Vec::new(),
                        data: Data::default(),
                        split: mode == 2,
                        sent: 0,
                        given: 0,
                    };
                    q.set_backend(Some(Box::new(backend)), &vu, &gif, &vif);
                }
                q.feed(&mut vu).t_enable(te);
                let mut words = Vec::new();
                program(&mut words);
                q.vif1(&mut vif, &mut vu, &words);
                q.run(&mut vu, &mut gif, &mut gs, Why::TBit);
                assert_eq!(q.t_stopped, te, "mode {mode}, TE1 {te}");
            }
        }
    }

    /// VU1 stopped by a T bit is still running to VIF1 (VU User's Manual,
    /// 1.3.3): what the list gives it then waits until the EE starts it
    /// again, wherever VU1 runs, its state taken to another queue meanwhile.
    /// The Sims counts the objects drawn where its list had VU1 stop: with
    /// VU1 already on to the next ones, it lost some and stopped.
    #[test]
    fn vif1_waits_for_a_stopped_vu1() {
        const NOP: (u32, u32) = (0x8000_033C, 0x0000_02FF);
        // At 0: a T bit, then the end; at 24 bytes, another program's end.
        let mut words = vec![code(0x4A, 5, 0)];
        for upper in [1 << 27, 1 << 30, 0, 1 << 30, 0] {
            words.extend([NOP.0, NOP.1 | upper]);
        }
        // Data, MSCAL 0, other data over it, MSCAL 3 with its ITOP.
        words.extend([code(0x01, 0, 0x0404), code(0x6C, 1, 0), 1, 1, 1, 1, code(0x14, 0, 0)]);
        words.extend([code(0x6C, 1, 0), 2, 2, 2, 2, code(0x04, 0, 7), code(0x14, 0, 3)]);
        let local = |split| {
            let mut engine = Vu1Engine::default();
            engine.set_split(split);
            Local {
                engine,
                records: Vec::new(),
                data: Data::default(),
                split,
                sent: 0,
                given: 0,
            }
        };
        for mode in 0..3 {
            for (te, moved) in [(false, false), (true, false), (true, true)] {
                let (mut vu, mut gif, mut gs, mut vif) = (Vu::new(1), Gif::default(), Gs::default(), Vif::new(1));
                let mut q = Vu1Queue::default();
                if mode > 0 {
                    q.set_backend(Some(Box::new(local(mode == 2))), &vu, &gif, &vif);
                }
                q.feed(&mut vu).t_enable(te);
                q.vif1(&mut vif, &mut vu, &words);
                q.run(&mut vu, &mut gif, &mut gs, Why::Save);
                let at = format!("mode {mode}, TE1 {te}, moved {moved}");
                assert_eq!((vu.data[0], vu.itop), if te { (1, 0) } else { (2, 7) }, "{at}");
                assert_eq!(vu.after_t.is_some(), te, "{at}");
                if moved {
                    // To the other place (a state saved, and loaded there).
                    q = Vu1Queue::default();
                    if mode == 0 {
                        q.set_backend(Some(Box::new(local(false))), &vu, &gif, &vif);
                    }
                }
                if te {
                    q.feed(&mut vu).start_at(1);
                    q.run(&mut vu, &mut gif, &mut gs, Why::Save);
                    assert_eq!((vu.data[0], vu.itop), (2, 7), "{at}");
                    assert!(vu.after_t.is_none(), "{at}");
                }
            }
        }
    }

    /// With the GS elsewhere, VU1's GIF data going there directly (split)
    /// leaves both GSs as when it goes through the EE side's GIF: the EE
    /// side's sees the same FINISH writes, the other the same data.
    #[test]
    fn split_matches_forwarded() {
        let words = stream();
        let mut runs = Vec::new();
        for split in [false, true] {
            let (mut vu, mut gif, mut gs, mut vif) = (Vu::new(1), Gif::default(), Gs::default(), Vif::new(1));
            gif.set_forward(true);
            let data = Data::default();
            let mut engine = Vu1Engine::default();
            engine.set_split(split);
            let backend = Local {
                engine,
                records: Vec::new(),
                data: std::rc::Rc::clone(&data),
                split,
                sent: 0,
                given: 0,
            };
            let mut q = Vu1Queue::default();
            q.set_backend(Some(Box::new(backend)), &vu, &gif, &vif);
            let (mut far_gif, mut far_gs) = (Gif::default(), Gs::default());
            let forward = |gif: &mut Gif, far_gif: &mut Gif, far_gs: &mut Gs| {
                let mut stream = Vec::new();
                gif.forward_to(&mut stream);
                let data: &std::cell::RefCell<Vec<(u32, Vec<u8>)>> = &data;
                replay_forwarded(
                    &stream,
                    far_gif,
                    far_gs,
                    &mut |first, upto| {
                        let mut out = Vec::new();
                        data.borrow_mut().retain(|(n, d)| {
                            if (first..=upto).contains(n) {
                                out.extend_from_slice(d);
                            }
                            *n > upto
                        });
                        Ok(out)
                    },
                    &mut |_| {},
                )
                .unwrap();
            };
            for part in words.chunks(7) {
                q.vif1(&mut vif, &mut vu, part);
            }
            q.feed(&mut vu).start_at(0);
            q.run(&mut vu, &mut gif, &mut gs, Why::VBlank);
            forward(&mut gif, &mut far_gif, &mut far_gs);
            for part in words.chunks(5) {
                q.vif1(&mut vif, &mut vu, part);
            }
            q.run(&mut vu, &mut gif, &mut gs, Why::Save);
            forward(&mut gif, &mut far_gif, &mut far_gs);
            assert_eq!(far_gif.qwords[0], 12, "each program kicked its two packets");
            assert_eq!(far_gif.qwords[1], 4);
            assert!(data.borrow().is_empty(), "all the data placed");
            runs.push((bytes(&gs), bytes(&far_gif), bytes(&far_gs)));
        }
        assert_eq!(runs[0], runs[1]);
    }
}
