//! The VIFs: the vector units' interfaces. A stream of 32-bit words: VIF
//! codes, each with its data. UNPACK writes vectors to VU memory, MPG
//! loads microprograms, MSCAL starts them, and VIF1 passes DIRECT data to
//! the GIF (path 2). VIF1 double-buffers VU1's memory (BASE, OFFSET,
//! TOPS).
//!
//! Microprograms run to their end when started.
//!
//! A VIF reaches its VU through a `VuSink`: VIF0 acts on VU0 at once
//! (`Direct`), VIF1 queues for VU1 (`vu1q`), which runs when what it owns
//! is needed. The VIF never reads VU memory: a masked UNPACK writes the
//! lanes it sets only. With VU1 elsewhere, VIF1's words go there too, to a
//! VIF1 of its own: this one keeps only its registers and counts, its
//! UNPACKs reading no values unless they change its registers (MODE 2).

use crate::gif::Gif;
use crate::gs::Gs;
use crate::vu::Vu;

/// Where UNPACK's data has its vectors' third elements.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Third {
    /// V4-32: the word given, and every fourth from there.
    At(usize),
    /// Anywhere (the other 32-bit formats).
    Any,
}

/// What a VIF does to its VU, and the GIF (VIF1's DIRECT).
pub trait VuSink {
    /// Sets the lanes given (x first) of data quadword `qaddr` (wrapped).
    fn write_lanes(&mut self, qaddr: u32, lanes: [Option<u32>; 4]);
    /// Sets the whole of data quadword `qaddr` (wrapped).
    fn write_vec(&mut self, qaddr: u32, v: [u32; 4]) {
        self.write_lanes(qaddr, v.map(Some));
    }
    /// Data memory itself, when the sink writes it at once (UNPACK's usual
    /// vectors then go straight there).
    fn data(&mut self) -> Option<&mut [u8]> {
        None
    }
    /// Micro memory's word at byte `at` (wrapped).
    fn write_micro(&mut self, at: u32, word: u32);
    fn micro_len(&self) -> u32;
    /// Starts a program at `pc` (None: where the last one stopped), with
    /// ITOP, and TOP when given (VIF1).
    fn start(&mut self, pc: Option<u32>, itop: u16, top: Option<u16>);
    /// A DIRECT quadword, to the GIF's path 2.
    fn direct(&mut self, q: u128);
    /// DIRECT's words, whole quadwords.
    fn direct_run(&mut self, words: &[u32]) {
        if self.values() {
            for q in words.as_chunks::<4>().0 {
                self.direct(q.iter().rev().fold(0u128, |a, &x| a << 32 | u128::from(x)));
            }
        }
    }
    /// The words of `words` in `range` are UNPACK's data, in which a vector's
    /// third element may be (a register's number, for the GIF).
    fn unpacked(&mut self, _words: &[u32], _range: std::ops::Range<usize>, _third: Third) {}
    /// Whether UNPACK's values, MPG's and DIRECT's words are wanted (else
    /// the VIF only counts them: another VIF takes them).
    fn values(&self) -> bool {
        true
    }
    /// Whether the VIF stops after an MSKPATH3 that lifts path 3's mask
    /// (`Vif::path3_released`): the bus then lets path 3 go there, between
    /// the work before and after it.
    fn stops_for_path3(&self) -> bool {
        false
    }
}

/// What VIF1 gave VU1 while a T bit had it stopped (`Vu::after_t`).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Late {
    Lanes(u32, [Option<u32>; 4]),
    Micro(u32, u32),
    Start(Option<u32>, u16, Option<u16>),
    Direct(Vec<u32>),
}

/// Acting on a VU at once.
pub struct Direct<'a> {
    pub vu: &'a mut Vu,
    pub gif: &'a mut Gif,
    pub gs: &'a mut Gs,
}

impl Direct<'_> {
    /// The EE starts VU1 (CMSAR1), one a T bit stopped too: then what VIF1
    /// gave it since goes on.
    pub fn start_at(&mut self, pc: u32) {
        let late = self.vu.after_t.take();
        let itop = self.vu.itop;
        self.start(Some(pc), itop, None);
        self.go_on(late);
    }

    /// FBRST: VU1 reset, no longer stopped.
    pub fn reset(&mut self) {
        let late = self.vu.after_t.take();
        self.vu.reset();
        self.go_on(late);
    }

    /// Gives VU1 `late`, up to the next T bit's stop.
    fn go_on(&mut self, late: Option<Vec<Late>>) {
        let mut late = late.unwrap_or_default().into_iter();
        while self.vu.after_t.is_none()
            && let Some(l) = late.next()
        {
            match l {
                Late::Lanes(qaddr, lanes) => self.write_lanes(qaddr, lanes),
                Late::Micro(at, word) => self.write_micro(at, word),
                Late::Start(pc, itop, top) => self.start(pc, itop, top),
                Late::Direct(words) => self.direct_run(&words),
            }
        }
        if let Some(w) = &mut self.vu.after_t {
            w.extend(late);
        }
    }
}

impl VuSink for Direct<'_> {
    fn write_lanes(&mut self, qaddr: u32, lanes: [Option<u32>; 4]) {
        if let Some(w) = &mut self.vu.after_t {
            w.push(Late::Lanes(qaddr, lanes));
            return;
        }
        for (k, v) in lanes.iter().enumerate() {
            if let Some(v) = v {
                self.vu.write_lane(qaddr, k, *v);
            }
        }
    }

    fn write_vec(&mut self, qaddr: u32, v: [u32; 4]) {
        if self.vu.after_t.is_some() {
            self.write_lanes(qaddr, v.map(Some));
            return;
        }
        self.vu.write_vec(qaddr, v);
    }

    fn data(&mut self) -> Option<&mut [u8]> {
        self.vu.after_t.is_none().then_some(&mut self.vu.data)
    }

    fn write_micro(&mut self, at: u32, word: u32) {
        if let Some(w) = &mut self.vu.after_t {
            w.push(Late::Micro(at, word));
            return;
        }
        let at = at as usize & (self.vu.micro.len() - 1);
        self.vu.micro[at..at + 4].copy_from_slice(&word.to_le_bytes());
        self.vu.micro_gen += 1;
        if self.vu.busy() {
            self.vu.look();
        }
    }

    fn micro_len(&self) -> u32 {
        self.vu.micro.len() as u32
    }

    fn start(&mut self, pc: Option<u32>, itop: u16, top: Option<u16>) {
        if let Some(w) = &mut self.vu.after_t {
            w.push(Late::Start(pc, itop, top));
            return;
        }
        self.vu.itop = itop;
        if let Some(top) = top {
            self.vu.top = top;
        }
        let pc = pc.unwrap_or(self.vu.pc);
        self.vu.run(pc, self.gif, self.gs);
        // VU1's queue (its GIF recording): a T bit's end goes with what it
        // recorded, its interrupt raised where that is replayed
        // (`Vu1Queue::run`), VU1 here or elsewhere alike.
        if self.vu.t_stopped
            && let Some(c) = self.gif.capture.as_mut()
        {
            self.vu.t_stopped = false;
            self.vu.after_t = Some(Vec::new());
            c.t_stop();
        }
    }

    fn direct(&mut self, q: u128) {
        if self.vu.after_t.is_some() {
            self.direct_run(&bytemuck::cast::<[u8; 16], [u32; 4]>(q.to_le_bytes()));
            return;
        }
        self.gif.write(1, q, self.gs);
    }

    fn direct_run(&mut self, words: &[u32]) {
        if let Some(w) = &mut self.vu.after_t {
            match w.last_mut() {
                Some(Late::Direct(d)) => d.extend_from_slice(words),
                _ => w.push(Late::Direct(words.to_vec())),
            }
            return;
        }
        self.gif.write_bytes(1, bytemuck::cast_slice(words), self.gs);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum Pending {
    None,
    /// STMASK, STROW, STCOL: words left.
    Mask,
    Row(u32),
    Col(u32),
    /// MPG: words left, and where the next one goes (in bytes).
    Mpg(u32, u32),
    /// DIRECT: words left (sent four at a time).
    Direct(u32),
    /// UNPACK: vectors left.
    Unpack(u32),
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Vif {
    pub index: usize,
    pub cl: u32,
    pub wl: u32,
    pub mode: u32,
    pub mask: u32,
    pub row: [u32; 4],
    pub col: [u32; 4],
    pub itops: u32,
    pub base: u32,
    pub ofst: u32,
    pub tops: u32,
    pub dbf: bool,
    pub mark: u32,
    /// The last VIFcode (the CODE register).
    pub code: u32,
    pending: Pending,
    /// The words of a quadword for DIRECT, and of a vector for UNPACK.
    buffer: Vec<u32>,
    /// Bits left over between UNPACK input words.
    bytes: Vec<u8>,
    /// UNPACK: destination (quadwords), vectors written in this unpack.
    addr: u32,
    written: u32,
    /// An interrupt was asked for (a code with its IRQ bit).
    pub irq: bool,
    /// STAT's INT: a code with its IRQ bit was met, until FBRST's STC (or
    /// RST) clears it. Games' interrupt handlers check it. Saved apart, as
    /// the five below (`carried`).
    #[serde(skip)]
    pub int: bool,
    /// Stalled by a code's IRQ bit (STAT's VIS) once it and its data were
    /// done, until FBRST's STC: the words given since wait in `held`.
    /// ERR's MII (`mask_irq`) masks the stall and the interrupt.
    #[serde(skip)]
    pub stalled: bool,
    #[serde(skip)]
    pub held: Vec<u32>,
    #[serde(skip)]
    stall_next: bool,
    #[serde(skip)]
    pub mask_irq: bool,
    /// STAT's MRK: a MARK was met, until FBRST's RST.
    #[serde(skip)]
    pub mrk: bool,
    /// Microprograms started, for diagnostics.
    pub calls: u64,
    /// VIF1's MSKPATH3: path 3 masked (GIF_STAT's M3P).
    #[serde(skip)]
    pub mask_path3: bool,
    /// An MSKPATH3 just lifted the mask: the VIF took no more words
    /// (`write`), for path 3 to go first (see `VuSink::stops_for_path3`).
    #[serde(skip)]
    pub path3_released: bool,
    /// The next word's place in its quadword (0 to 3): V3's w depends on
    /// it. Saved apart (state format 7).
    #[serde(skip)]
    pub qpos: u8,
    /// Diagnostics: VU memory's quadwords to watch (from, to), and what
    /// wrote there: UNPACKs, their vectors, programs started.
    #[serde(skip)]
    pub watch: Option<(u32, u32)>,
    #[serde(skip)]
    pub watched: Vec<String>,
    /// Diagnostics: the EE address of the DMA's current quadword.
    #[serde(skip)]
    pub dma_source: u32,
}

/// What a save state keeps of a VIF after the machine (state format 16):
/// `int`, `stalled`, `stall_next`, `mask_irq`, `mrk`, `mask_path3`; `held`.
pub(crate) type Carried = ([bool; 6], Vec<u32>);

impl Vif {
    pub(crate) fn carried(&self) -> Carried {
        let flags = [
            self.int,
            self.stalled,
            self.stall_next,
            self.mask_irq,
            self.mrk,
            self.mask_path3,
        ];
        (flags, self.held.clone())
    }

    pub(crate) fn set_carried(&mut self, (flags, held): Carried) {
        [
            self.int,
            self.stalled,
            self.stall_next,
            self.mask_irq,
            self.mrk,
            self.mask_path3,
        ] = flags;
        self.held = held;
    }

    pub fn new(index: usize) -> Self {
        Self {
            index,
            cl: 1,
            wl: 1,
            mode: 0,
            mask: 0,
            row: [0; 4],
            col: [0; 4],
            itops: 0,
            base: 0,
            ofst: 0,
            tops: 0,
            dbf: false,
            mark: 0,
            code: 0,
            pending: Pending::None,
            buffer: Vec::with_capacity(4),
            bytes: Vec::with_capacity(16),
            addr: 0,
            written: 0,
            irq: false,
            int: false,
            stalled: false,
            held: Vec::new(),
            mrk: false,
            stall_next: false,
            mask_irq: false,
            calls: 0,
            mask_path3: false,
            path3_released: false,
            qpos: 0,
            watch: None,
            watched: Vec::new(),
            dma_source: 0,
        }
    }

    /// At a quadword's start, the next word a code: no code's data under way.
    pub fn at_start(&self) -> bool {
        self.qpos == 0 && matches!(self.pending, Pending::None)
    }

    /// Feeds words to the VIF: those it took (all, unless a code with its
    /// IRQ bit stalled it: the rest are for after the stall, see `held`).
    pub fn write(&mut self, words: &[u32], vu: &mut impl VuSink) -> usize {
        let mut i = 0;
        while i < words.len() && !self.stalled && !self.path3_released {
            // NOPs (a list's padding), all at once: the last is the code read.
            if matches!(self.pending, Pending::None) {
                let nops = words[i..].iter().take_while(|&&w| w >> 24 == 0).count();
                if nops > 0 {
                    i += nops;
                    self.code = words[i - 1];
                    self.qpos = ((usize::from(self.qpos) + nops) % 4) as u8;
                    continue;
                }
                // The codes that only set a register: a third of those From
                // Russia with Love sends.
                if matches!(words[i] >> 24, 0x01..=0x05) {
                    self.set_register(words[i]);
                    i += 1;
                    self.qpos = (self.qpos + 1) % 4;
                    continue;
                }
                // STMASK, STROW, STCOL with their words.
                if let (0x20, Some(&mask)) = (words[i] >> 24, words.get(i + 1)) {
                    (self.code, self.mask) = (words[i], mask);
                    i += 2;
                    self.qpos = (self.qpos + 2) % 4;
                    continue;
                }
                if let (0x30 | 0x31, Some(four)) = (words[i] >> 24, words[i + 1..].first_chunk::<4>()) {
                    self.code = words[i];
                    *if self.code >> 24 == 0x30 {
                        &mut self.row
                    } else {
                        &mut self.col
                    } = *four;
                    i += 5;
                    self.qpos = (self.qpos + 1) % 4;
                    continue;
                }
                let n = self.counted(words, i, vu);
                if n > 0 {
                    i += n;
                    self.qpos = ((usize::from(self.qpos) + n) % 4) as u8;
                    continue;
                }
            }
            // MPG's and DIRECT's data, in one go (DIRECT's in whole
            // quadwords).
            let bulk = self.bulk(&words[i..], vu);
            if bulk > 0 {
                i += bulk;
                self.qpos = ((usize::from(self.qpos) + bulk) % 4) as u8;
                self.check_stall();
                continue;
            }
            // UNPACK's data, vectors at a time, from the words themselves.
            if matches!(self.pending, Pending::Unpack(_)) && self.bytes.is_empty() {
                let third = self.third(i);
                let n = self.unpack_words(&words[i..], vu);
                if n > 0 {
                    if let Some(third) = third {
                        vu.unpacked(words, i..i + n, third);
                    }
                    i += n;
                    self.qpos = ((usize::from(self.qpos) + n) % 4) as u8;
                    self.check_stall();
                    continue;
                }
            }
            if matches!(self.pending, Pending::Unpack(_))
                && let Some(third) = self.third(i)
            {
                vu.unpacked(words, i..i + 1, third);
            }
            self.word(words[i], vu);
            self.qpos = (self.qpos + 1) % 4;
            i += 1;
            self.check_stall();
        }
        i
    }

    /// An UNPACK at word `at` whose vectors are only counted (`VuSink::values`)
    /// and are all in `words`: done in one step, as `command` and
    /// `unpack_words` would. The words used; 0: not such a one.
    fn counted(&mut self, words: &[u32], at: usize, vu: &mut impl VuSink) -> usize {
        let w = words[at];
        // (0x60 to 0x7F, without the IRQ bit.)
        if w >> 29 != 3 || self.wl > self.cl || self.mode == 2 || self.watch.is_some() || vu.values() {
            return 0;
        }
        let (elements, bits) = Self::format_of(w);
        if bits == 4 {
            return 0;
        }
        let size = if bits == 5 { 2 } else { elements * bits / 8 };
        let n = match (w >> 16) & 0xFF {
            0 => 256,
            n => n,
        };
        let end = at + 1 + (n * size).div_ceil(4) as usize;
        if end > words.len() {
            return 0;
        }
        self.code = w;
        let tops = if w & 0x8000 != 0 && self.index == 1 {
            self.tops
        } else {
            0
        };
        self.addr = ((w & 0x3FF) + tops) & 0x3FF;
        self.written = n;
        self.bytes.clear();
        if bits == 32 {
            let third = if elements == 4 { Third::At(at + 3) } else { Third::Any };
            vu.unpacked(words, at + 1..end, third);
        }
        end - at
    }

    /// What the VIF's FIFO holds, in words (VIF0's 8 quadwords, VIF1's
    /// 16): a stalled VIF's channel goes on until it is full.
    pub fn fifo_words(&self) -> usize {
        if self.index == 0 { 32 } else { 64 }
    }

    /// A code with its IRQ bit, done with its data: the VIF stalls.
    fn check_stall(&mut self) {
        if self.stall_next && matches!(self.pending, Pending::None) {
            self.stall_next = false;
            self.stalled = true;
        }
    }

    /// FBRST's STC: the stall lifted (and STAT's INT cleared); the words
    /// held meanwhile, to give the VIF again.
    pub fn resume(&mut self) -> Vec<u32> {
        self.int = false;
        self.stalled = false;
        std::mem::take(&mut self.held)
    }

    /// FBRST's RST: whatever was under way dropped.
    pub fn reset(&mut self) {
        self.int = false;
        self.stalled = false;
        self.stall_next = false;
        self.held.clear();
        self.mrk = false;
        self.pending = Pending::None;
        self.qpos = 0;
        self.buffer.clear();
        self.bytes.clear();
    }

    /// UNPACK, with no bits left over from earlier words: unpacks the
    /// vectors `words` hold whole, as `unpack_word` would word by word, and
    /// returns the words used (the rest of the last one kept in `bytes`
    /// for the next vector, or padding after the last vector).
    fn unpack_words(&mut self, words: &[u32], vu: &mut impl VuSink) -> usize {
        let (elements, bits) = self.format();
        // The undefined 4-bit formats: word by word.
        if bits == 4 {
            return 0;
        }
        let at = if !vu.values() && (self.mode != 2 || bits == 5) {
            // The vectors counted only.
            let size = if bits == 5 { 2 } else { (elements * bits / 8) as usize };
            self.unpack_skip(words.len() * 4, size)
        } else {
            let signed = self.code & (1 << 14) == 0;
            match bits {
                32 => self.unpack_run::<32>(words, elements, signed, vu),
                16 => self.unpack_run::<16>(words, elements, signed, vu),
                5 => self.unpack_run::<5>(words, elements, signed, vu),
                _ => self.unpack_run::<8>(words, elements, signed, vu),
            }
        };
        let byte = |b: usize| (words[b / 4] >> (8 * (b % 4))) as u8;
        let used = at.div_ceil(4);
        if self.vectors_left() == 0 {
            // The rest of the last word is padding.
            self.pending = Pending::None;
        } else {
            self.bytes.extend((at..used * 4).map(byte));
        }
        used
    }

    /// MPG's or DIRECT's words, as many as `words` has (DIRECT's whole
    /// quadwords): the words used.
    fn bulk(&mut self, words: &[u32], vu: &mut impl VuSink) -> usize {
        match self.pending {
            Pending::Mpg(left, at) => {
                let k = (left as usize).min(words.len());
                if k == 0 {
                    return 0;
                }
                // Micro memory is 4 or 16 KiB: wrapped with a mask.
                let wrap = vu.micro_len() - 1;
                debug_assert!(vu.micro_len().is_power_of_two());
                if vu.values() {
                    for (j, &w) in words[..k].iter().enumerate() {
                        vu.write_micro((at + 4 * j as u32) & wrap, w);
                    }
                }
                // As word by word: the address wrapped before each word.
                let last = (at + 4 * (k as u32 - 1)) & wrap;
                self.pending = if left as usize > k {
                    Pending::Mpg(left - k as u32, last + 4)
                } else {
                    Pending::None
                };
                k
            }
            Pending::Direct(left) if self.buffer.is_empty() => {
                let k = (left as usize).min(words.len()) & !3;
                if k == 0 {
                    return 0;
                }
                vu.direct_run(&words[..k]);
                self.pending = if left as usize > k {
                    Pending::Direct(left - k as u32)
                } else {
                    Pending::None
                };
                k
            }
            _ => 0,
        }
    }

    fn word(&mut self, w: u32, vu: &mut impl VuSink) {
        match self.pending {
            Pending::None => self.command(w, vu),
            Pending::Mask => {
                self.mask = w;
                self.pending = Pending::None;
            }
            Pending::Row(left) => {
                self.row[(4 - left) as usize] = w;
                self.pending = if left > 1 {
                    Pending::Row(left - 1)
                } else {
                    Pending::None
                };
            }
            Pending::Col(left) => {
                self.col[(4 - left) as usize] = w;
                self.pending = if left > 1 {
                    Pending::Col(left - 1)
                } else {
                    Pending::None
                };
            }
            Pending::Mpg(left, at) => {
                let at = at % vu.micro_len();
                vu.write_micro(at, w);
                self.pending = if left > 1 {
                    Pending::Mpg(left - 1, at + 4)
                } else {
                    Pending::None
                };
            }
            Pending::Direct(left) => {
                self.buffer.push(w);
                if self.buffer.len() == 4 {
                    let q = self
                        .buffer
                        .iter()
                        .enumerate()
                        .fold(0u128, |a, (k, &x)| a | u128::from(x) << (32 * k));
                    self.buffer.clear();
                    vu.direct(q);
                }
                self.pending = if left > 1 {
                    Pending::Direct(left - 1)
                } else {
                    Pending::None
                };
            }
            Pending::Unpack(_) => self.unpack_word(w, vu),
        }
    }

    /// STCYCL, OFFSET, BASE, ITOP, STMOD (codes 1 to 5).
    fn set_register(&mut self, w: u32) {
        self.code = w;
        let imm = w & 0xFFFF;
        match (w >> 24) & 0x7F {
            // WL 0 writes 256 vectors a cycle (a filling unpack of 256 from
            // one input, say).
            0x01 => {
                self.cl = imm & 0xFF;
                self.wl = if imm >> 8 == 0 { 256 } else { imm >> 8 };
            }
            0x02 => {
                self.ofst = imm & 0x3FF;
                self.dbf = false;
                self.tops = self.base;
            }
            0x03 => self.base = imm & 0x3FF,
            0x04 => self.itops = imm & 0x3FF,
            _ => self.mode = imm & 3,
        }
    }

    fn command(&mut self, w: u32, vu: &mut impl VuSink) {
        self.code = w;
        let cmd = (w >> 24) & 0x7F;
        let num = (w >> 16) & 0xFF;
        let imm = w & 0xFFFF;
        // The IRQ bit: an interrupt, and a stall once the code is done
        // (unless ERR's MII masks them); MARK's interrupts without a stall.
        if w & (1 << 31) != 0 && !self.mask_irq {
            self.irq = true;
            self.int = true;
            self.stall_next = cmd != 0x07;
        }
        match cmd {
            0x00 => {}
            0x01..=0x05 => self.set_register(w),
            0x07 => {
                self.mark = imm;
                self.mrk = true;
            }
            // MSCAL, MSCALF; MSCNT.
            0x14 | 0x15 => self.start(Some(imm), vu),
            0x17 => self.start(None, vu),
            0x20 => self.pending = Pending::Mask,
            0x30 => self.pending = Pending::Row(4),
            0x31 => self.pending = Pending::Col(4),
            0x4A => {
                let n = if num == 0 { 256 } else { num };
                self.pending = Pending::Mpg(n * 2, imm * 8);
            }
            0x50 | 0x51 => {
                let n = if imm == 0 { 65536 } else { imm };
                self.buffer.clear();
                self.pending = Pending::Direct(n * 4);
            }
            0x60..=0x7F => {
                let n = if num == 0 { 256 } else { num };
                let flg = imm & 0x8000 != 0 && self.index == 1;
                self.addr = ((imm & 0x3FF) + if flg { self.tops } else { 0 }) & 0x3FF;
                self.written = 0;
                self.bytes.clear();
                self.pending = Pending::Unpack(n);
                if let Some((from, to)) = self.watch
                    && self.watched.len() < 4000
                    && self.addr <= to
                    && self.addr + n * self.wl.max(self.cl).max(1) >= from
                {
                    let line = format!(
                        "UNPACK {w:08x} at {:#05x} n {n} cl {} wl {} mode {} mask {:08x} row {:x?} col {:x?} tops {:#x} from {:08x}",
                        self.addr,
                        self.cl,
                        self.wl,
                        self.mode,
                        self.mask,
                        self.row,
                        self.col,
                        self.tops,
                        self.dma_source
                    );
                    self.watched.push(line);
                }
                // Vectors that need no input (filling writes) go out now.
                self.unpack_fill(vu);
            }
            // MSKPATH3 (VIF1): path 3 masked (bit 15) or not; games wait
            // for GIF_STAT to show it.
            0x06 if self.index == 1 => {
                let masked = imm & 0x8000 != 0;
                if self.mask_path3 && !masked && vu.stops_for_path3() {
                    self.path3_released = true;
                }
                self.mask_path3 = masked;
            }
            // NOP, FLUSHE, FLUSH, FLUSHA: nothing to wait for.
            _ => {}
        }
    }

    /// MSCAL/MSCNT: TOP and ITOP for the program, double buffering on VIF1,
    /// then the program runs.
    fn start(&mut self, pc: Option<u32>, vu: &mut impl VuSink) {
        if self.watch.is_some() && self.watched.len() < 4000 {
            self.watched
                .push(format!("START {pc:x?} tops {:#x} itops {:#x}", self.tops, self.itops));
        }
        let mut top = None;
        if self.index == 1 {
            top = Some(self.tops as u16);
            self.dbf = !self.dbf;
            // A 10-bit register: VU1's memory is 1024 quadwords.
            self.tops = (self.base + if self.dbf { self.ofst } else { 0 }) & 0x3FF;
        }
        self.calls += 1;
        vu.start(pc, self.itops as u16, top);
    }

    /// Where the vectors' third elements are from word `at` on, the next of
    /// UNPACK's data. None for smaller elements: nothing to write a register
    /// with, but coordinates and colours like its number.
    fn third(&self, at: usize) -> Option<Third> {
        match self.format() {
            (4, 32) => Some(Third::At(at + (6 - self.bytes.len() / 4 % 4) % 4)),
            (_, 32) => Some(Third::Any),
            _ => None,
        }
    }

    // --- UNPACK ------------------------------------------------------------------

    /// The unpack's format: elements per vector and bits per element
    /// (V4-5: 4 elements in 16 bits).
    fn format(&self) -> (u32, u32) {
        Self::format_of(self.code)
    }

    fn format_of(code: u32) -> (u32, u32) {
        let cmd = (code >> 24) & 0x7F;
        let vl = cmd & 3;
        let vn = (cmd >> 2) & 3;
        if vn == 3 && vl == 3 { (4, 5) } else { (vn + 1, 32 >> vl) }
    }

    /// A register the VIF keeps, by its offset in the VIF's block: STAT's
    /// VPS (waiting for a code's data), MRK, MARK, CYCLE, MODE, NUM (vectors left of
    /// an UNPACK; VIF0's 8 bits, VIF1's 10), MASK, the ROW and COL
    /// registers, ITOPS, and VIF1's BASE, OFST and TOPS. Others: `None`.
    pub fn read_reg(&self, offset: u32) -> Option<u32> {
        Some(match offset {
            // VPS: waiting for a code's data (1), or stalled with codes
            // waiting (2, decoding).
            0x00 => {
                let vps = if self.stalled && !self.held.is_empty() {
                    2
                } else {
                    u32::from(self.pending != Pending::None)
                };
                vps | u32::from(self.mrk) << 6 | u32::from(self.stalled) << 10 | u32::from(self.int) << 11
            }
            // MARK: the last MARK code's (or the EE's write).
            0x30 => self.mark,
            0x40 => (self.cl & 0xFF) | (self.wl & 0xFF) << 8,
            0x50 => self.mode,
            0x60 => self.vectors_left() & if self.index == 0 { 0xFF } else { 0x3FF },
            0x70 => self.mask,
            0x80 => self.code,
            0x90 => self.itops,
            0xA0 if self.index == 1 => self.base,
            0xB0 if self.index == 1 => self.ofst,
            0xC0 if self.index == 1 => self.tops,
            0x100..0x140 => self.row[((offset - 0x100) / 0x10) as usize],
            0x140..0x180 => self.col[((offset - 0x140) / 0x10) as usize],
            _ => return None,
        })
    }

    fn vectors_left(&self) -> u32 {
        match self.pending {
            Pending::Unpack(n) => n,
            _ => 0,
        }
    }

    /// Whether the next vector takes input: in filling mode (WL > CL),
    /// only the first CL of each WL do.
    fn needs_data(&self) -> bool {
        self.wl <= self.cl || self.written % self.wl.max(1) < self.cl
    }

    fn unpack_word(&mut self, w: u32, vu: &mut impl VuSink) {
        let (elements, bits) = self.format();
        let vector_bytes = if bits == 5 { 2 } else { (elements * bits / 8) as usize };
        let v3 = elements == 3 && bits != 5;
        let next_bytes = vector_bytes / 3;
        // The last V3 vector, waiting for its w (`v3_waits`): this word is
        // the next code, its first element the w.
        let last = v3 && self.bytes.len() >= vector_bytes && self.needs_data() && self.data_vectors_left() == 1;
        self.bytes.extend_from_slice(&w.to_le_bytes());
        // Where this word ends in its quadword (`qpos`), in bytes.
        let word_end = usize::from(self.qpos) * 4 + 4;
        while self.vectors_left() > 0 && self.needs_data() && self.bytes.len() >= vector_bytes {
            // The buffer ends with this word: the vector starts that far back.
            let ends_quadword = (word_end + 32 - self.bytes.len() % 16 + vector_bytes).is_multiple_of(16);
            if v3 && !ends_quadword && !last && self.bytes.len() < vector_bytes + next_bytes && self.v3_waits() {
                break;
            }
            // At most 16 bytes (V4-32).
            let mut data = [0u8; 16];
            data[..vector_bytes].copy_from_slice(&self.bytes[..vector_bytes]);
            self.bytes.drain(..vector_bytes);
            // V3's w, as in `unpack_run`: 0 when the vector ends its
            // quadword of input, else the next element (read, not used up).
            let zero_w = v3 && ends_quadword;
            let has_next = v3 && !zero_w && self.bytes.len() >= next_bytes;
            if has_next {
                data[vector_bytes..vector_bytes + next_bytes].copy_from_slice(&self.bytes[..next_bytes]);
            }
            let signed = self.code & (1 << 14) == 0;
            let get = |k: usize| -> u32 {
                match bits {
                    32 => u32::from_le_bytes(data[4 * k..4 * k + 4].try_into().unwrap_or_default()),
                    16 => {
                        let v = u16::from_le_bytes([data[2 * k], data[2 * k + 1]]);
                        if signed { v as i16 as i32 as u32 } else { u32::from(v) }
                    }
                    8 => {
                        if signed {
                            data[k] as i8 as i32 as u32
                        } else {
                            u32::from(data[k])
                        }
                    }
                    _ => v4_5(u16::from_le_bytes([data[0], data[1]]))[k],
                }
            };
            let next = if zero_w { Some(0) } else { has_next.then(|| get(3)) };
            self.write_vector(lanes(elements, get, next), vu);
            // Filling vectors after this one, if any.
            self.unpack_fill(vu);
        }
        if self.vectors_left() == 0 {
            // The rest of the last word is padding.
            self.bytes.clear();
            self.pending = Pending::None;
            if last {
                // The word was the next code's.
                self.command(w, vu);
            }
        }
    }

    /// Whether a V3 vector whose w is the next word's first element waits
    /// for it (the bulk path reads it there): not the last one of an
    /// UNPACK with its IRQ bit, which must stall before the next code
    /// (its w left as it is).
    fn v3_waits(&self) -> bool {
        !(self.stall_next && self.data_vectors_left() == 1)
    }

    /// The vectors still to come that take input (`needs_data`).
    fn data_vectors_left(&self) -> u32 {
        let n = self.vectors_left();
        if self.wl <= self.cl {
            return n;
        }
        let wl = self.wl.max(1);
        (0..n).filter(|k| (self.written + k) % wl < self.cl).count() as u32
    }

    /// `unpack_words`' vectors, of `BITS`-bit elements (5: V4-5's, the last
    /// of one): the bytes used.
    fn unpack_run<const BITS: u32>(
        &mut self,
        words: &[u32],
        elements: u32,
        signed: bool,
        vu: &mut impl VuSink,
    ) -> usize {
        let size = (elements * BITS / 8) as usize;
        let get = |at: usize, k: usize| -> u32 {
            match BITS {
                32 => words[at / 4 + k],
                16 => {
                    let b = at + 2 * k;
                    let v = (words[b / 4] >> (8 * (b % 4))) as u16;
                    if signed { v as i16 as i32 as u32 } else { u32::from(v) }
                }
                5 => v4_5((words[at / 4] >> (8 * (at % 4))) as u16)[k],
                _ => {
                    let b = at + k;
                    let v = (words[b / 4] >> (8 * (b % 4))) as u8;
                    if signed { v as i8 as i32 as u32 } else { u32::from(v) }
                }
            }
        };
        let total = words.len() * 4;
        let mut at = 0;
        // The usual cases: every vector takes input, none changes the row
        // (MODE 2's do when written straight into VU memory).
        let masked = (self.code >> 24) & 0x10 != 0;
        // MODE 2 with VU1 elsewhere: its row summed all the same.
        let mode_ok = BITS == 5 || self.mode <= 1 || self.mode == 2 && !masked && (vu.data().is_some() || !vu.values());
        if self.wl <= self.cl && mode_ok && self.watch.is_none() {
            at = match elements {
                1 => self.unpack_fast::<1, BITS>(words, signed, size, vu),
                2 => self.unpack_fast::<2, BITS>(words, signed, size, vu),
                3 => self.unpack_fast::<3, BITS>(words, signed, size, vu),
                _ => self.unpack_fast::<4, BITS>(words, signed, size, vu),
            };
        }
        while self.vectors_left() > 0 {
            if !self.needs_data() {
                self.write_vector([None; 4], vu);
                continue;
            }
            if at + size > total {
                break;
            }
            // V3's w: the next element, or 0 when the vector ends its
            // quadword of input (PCSX2's rule for V3-16, which it tested
            // on the console; ps2autotests' V3-32 wants a w written).
            let end = at + size;
            let next = match elements {
                3 if (usize::from(self.qpos) * 4 + end).is_multiple_of(16) => Some(0),
                // Before a stall: from the word read only, as word by word.
                3 if !self.v3_waits() => (!end.is_multiple_of(4) && end + size / 3 <= total).then(|| get(at, 3)),
                3 if end + size / 3 <= total => Some(get(at, 3)),
                // The next word not here yet: word by word from here.
                3 => break,
                _ => None,
            };
            self.write_vector(lanes(elements, |k| get(at, k), next), vu);
            at += size;
        }
        at
    }

    /// `unpack_run`'s vectors while they are whole ones of the usual cases
    /// (its caller checks): the bytes used. A V3 vector whose w is not here
    /// is left to it, with the rest.
    #[inline(always)]
    fn unpack_fast<const N: usize, const BITS: u32>(
        &mut self,
        words: &[u32],
        signed: bool,
        size: usize,
        vu: &mut impl VuSink,
    ) -> usize {
        let total = words.len() * 4;
        let masked = (self.code >> 24) & 0x10 != 0;
        // (V4-5 takes no MODE: see `write_vector`.)
        let mode = if BITS == 5 { 0 } else { self.mode };
        let add = if mode == 1 { self.row } else { [0; 4] };
        let wl = self.wl.max(1);
        let n = (self.vectors_left() as usize).min(total / size);
        // Only MODE 2's row wanted (VU1 elsewhere, `unpack_run`): written
        // into one quadword, over and over.
        let mut scratch = [0u8; 16];
        let row_only = mode == 2 && !vu.values();
        let data = if row_only { Some(&mut scratch[..]) } else { vu.data() };
        let Some(data) = data else {
            return 0;
        };
        let place = (self.written % wl, self.addr + self.written / wl * self.cl, wl, self.cl);
        // V3's w: where the data starts in its quadword, and whether
        // the last vector's must not be read ahead (`v3_waits`).
        let v3 = (
            usize::from(self.qpos) * 4,
            self.vectors_left() as usize,
            self.stall_next,
        );
        let k = if masked {
            unpack_masked::<N, BITS>(words, n, signed, (add, &self.mask_rows()), data, place, v3)
        } else {
            unpack_plain::<N, BITS>(words, n, signed, (mode, &mut self.row), data, place, v3)
        };
        self.written += k as u32;
        if let Pending::Unpack(left) = self.pending {
            self.pending = Pending::Unpack(left - k as u32);
        }
        k * size
    }

    /// By row of the mask (a cycle's vectors, the fourth on alike): the bits
    /// from the data, those written, and the others' values.
    fn mask_rows(&self) -> [[[u32; 4]; 3]; 4] {
        std::array::from_fn(|row| {
            let m = |k: usize| (self.mask >> (row * 8 + 2 * k)) & 3;
            [
                std::array::from_fn(|k| if m(k) == 0 { u32::MAX } else { 0 }),
                std::array::from_fn(|k| if m(k) == 3 { 0 } else { u32::MAX }),
                std::array::from_fn(|k| match m(k) {
                    1 => self.row[k],
                    2 => self.col[row],
                    _ => 0,
                }),
            ]
        })
    }

    /// `unpack_words`' vectors, counted, not read: of `total` bytes, those
    /// they use (`size` a vector).
    fn unpack_skip(&mut self, total: usize, size: usize) -> usize {
        let mut at = 0;
        // No filling: every vector takes input, counted in one go.
        if self.wl <= self.cl
            && let Pending::Unpack(n) = self.pending
        {
            let k = n.min((total / size) as u32);
            self.written += k;
            self.pending = Pending::Unpack(n - k);
            at = k as usize * size;
        }
        while let Pending::Unpack(n) = self.pending
            && n > 0
        {
            if self.needs_data() {
                if at + size > total {
                    break;
                }
                at += size;
            }
            self.written += 1;
            self.pending = Pending::Unpack(n - 1);
        }
        at
    }

    /// Filling writes: vectors with no input, from the row and column
    /// registers through the mask.
    fn unpack_fill(&mut self, vu: &mut impl VuSink) {
        while self.vectors_left() > 0 && !self.needs_data() {
            self.write_vector([None; 4], vu);
        }
        if self.vectors_left() == 0 {
            self.pending = Pending::None;
        }
    }

    /// Writes a vector (masked, with the row added or accumulated) at the
    /// next address.
    fn write_vector(&mut self, data: [Option<u32>; 4], vu: &mut impl VuSink) {
        let wl = self.wl.max(1);
        let cycle = self.written % wl;
        let dest = if self.wl <= self.cl {
            self.addr + (self.written / wl) * self.cl + cycle
        } else {
            self.addr + self.written
        };
        let masked = (self.code >> 24) & 0x10 != 0;
        // V4-5 takes no MODE ("except when the input data is in V4-5
        // format", the EE User's Manual 6.3.7). 007: From Russia with Love
        // sends normals and a flag so, between vectors the row is added to.
        // (As `unpack_fast` has it.)
        let mode = if self.format().1 == 5 { 0 } else { self.mode };
        if let Some((from, to)) = self.watch
            && (from..=to).contains(&(dest & 0x3FF))
            && self.watched.len() < 4000
        {
            self.watched
                .push(format!("  write {:#05x} data {data:x?}", dest & 0x3FF));
        }
        if !masked && mode == 0 {
            // The lanes given, as they are.
            vu.write_lanes(dest, data);
            self.written += 1;
            if let Pending::Unpack(n) = self.pending {
                self.pending = Pending::Unpack(n - 1);
            }
            return;
        }
        let row = cycle.min(3);
        let mut out = [None; 4];
        for k in 0..4 {
            let m = if masked {
                (self.mask >> (row * 8 + 2 * k as u32)) & 3
            } else {
                0
            };
            let value = match (m, data[k]) {
                (0, Some(v)) => Some(match mode {
                    1 => v.wrapping_add(self.row[k]),
                    2 => {
                        self.row[k] = self.row[k].wrapping_add(v);
                        self.row[k]
                    }
                    // Mode 3 (undocumented): the value as it is, kept in
                    // the row (a lane masked to the row repeats it).
                    3 => {
                        self.row[k] = v;
                        v
                    }
                    _ => v,
                }),
                (0, None) => None,
                (1, _) => Some(self.row[k]),
                (2, _) => Some(self.col[row as usize]),
                _ => None,
            };
            out[k] = value;
        }
        vu.write_lanes(dest, out);
        self.written += 1;
        if let Pending::Unpack(n) = self.pending {
            self.pending = Pending::Unpack(n - 1);
        }
    }
}

/// V4-5's elements, from its 16 bits: x, y and z five each (times 8), w
/// the last (times 128).
fn v4_5(v: u16) -> [u32; 4] {
    let v = u32::from(v);
    [
        (v & 0x1F) << 3,
        ((v >> 5) & 0x1F) << 3,
        ((v >> 10) & 0x1F) << 3,
        (v >> 15) << 7,
    ]
}

/// An unpacked vector's lanes, from its elements (`get`): a scalar fills
/// the four; V2 writes x, y, x, y; V3 writes the next element in the input
/// as w (`next`: read, not used up), when it came already.
fn lanes(elements: u32, get: impl Fn(usize) -> u32, next: Option<u32>) -> [Option<u32>; 4] {
    match elements {
        1 => [Some(get(0)); 4],
        2 => [Some(get(0)), Some(get(1)), Some(get(0)), Some(get(1))],
        3 => [Some(get(0)), Some(get(1)), Some(get(2)), next],
        _ => [Some(get(0)), Some(get(1)), Some(get(2)), Some(get(3))],
    }
}

/// `Vif::unpack_fast`'s unmasked vectors (of `N` `BITS`-bit elements),
/// written straight into VU data memory `data`: at most `n`, from the
/// start of `words`, with MODE (0, 1 or 2) and the row. `place` is the first's
/// (cycle, base, WL, CL), `v3` the data's byte in its quadword, the
/// vectors left and whether the UNPACK stalls after (V3's w as
/// `unpack_fast` reads it). The vectors written.
#[inline(never)]
fn unpack_plain<const N: usize, const BITS: u32>(
    words: &[u32],
    n: usize,
    signed: bool,
    (mode, row): (u32, &mut [u32; 4]),
    data: &mut [u8],
    place: (u32, u32, u32, u32),
    v3: (usize, usize, bool),
) -> usize {
    match mode {
        0 => unpack_mode::<N, BITS, 0>(words, n, signed, row, data, place, v3),
        1 => unpack_mode::<N, BITS, 1>(words, n, signed, row, data, place, v3),
        _ => unpack_mode::<N, BITS, 2>(words, n, signed, row, data, place, v3),
    }
}

/// `unpack_plain` for one MODE: the elements read from the words as they
/// are (the caller's `n` keeps them inside, V3's w checked here).
#[inline(always)]
fn unpack_mode<const N: usize, const BITS: u32, const MODE: u32>(
    words: &[u32],
    n: usize,
    signed: bool,
    row: &mut [u32; 4],
    data: &mut [u8],
    (mut cycle, mut base, wl, cl): (u32, u32, u32, u32),
    (qbyte, left, stall_next): (usize, usize, bool),
) -> usize {
    let size = N * BITS as usize / 8;
    let qmask = data.len() / 16 - 1;
    let input = Input::<BITS>::new(words, signed);
    let mut at = 0;
    for k in 0..n {
        let Some(v) = input.vector::<N>(at, (qbyte, k + 1 < left || !stall_next)) else {
            return k;
        };
        let q = ((base + cycle) as usize & qmask) * 16;
        let out: &mut [u8; 16] = (&mut data[q..q + 16]).try_into().expect("a quadword");
        for j in 0..4 {
            let x = match MODE {
                0 => v[j],
                1 => v[j].wrapping_add(row[j]),
                _ => {
                    row[j] = row[j].wrapping_add(v[j]);
                    row[j]
                }
            };
            out[4 * j..4 * j + 4].copy_from_slice(&x.to_le_bytes());
        }
        at += size;
        cycle += 1;
        if cycle == wl {
            cycle = 0;
            base += cl;
        }
    }
    n
}

/// `unpack_mode` with a mask, the row added or not (MODE 0 or 1). `rows`: by
/// row of the mask, the bits the input gives, those written, and the values
/// of the others (`unpack_fast`).
#[inline(never)]
fn unpack_masked<const N: usize, const BITS: u32>(
    words: &[u32],
    n: usize,
    signed: bool,
    (add, rows): ([u32; 4], &[[[u32; 4]; 3]; 4]),
    data: &mut [u8],
    (mut cycle, mut base, wl, cl): (u32, u32, u32, u32),
    (qbyte, left, stall_next): (usize, usize, bool),
) -> usize {
    let size = N * BITS as usize / 8;
    let qmask = data.len() / 16 - 1;
    let input = Input::<BITS>::new(words, signed);
    let mut at = 0;
    for k in 0..n {
        let Some(v) = input.vector::<N>(at, (qbyte, k + 1 < left || !stall_next)) else {
            return k;
        };
        let [given, written, fixed] = &rows[cycle.min(3) as usize];
        let q = ((base + cycle) as usize & qmask) * 16;
        let out: &mut [u8; 16] = (&mut data[q..q + 16]).try_into().expect("a quadword");
        let old: [u32; 4] =
            std::array::from_fn(|j| u32::from_le_bytes([out[4 * j], out[4 * j + 1], out[4 * j + 2], out[4 * j + 3]]));
        let new: [u32; 4] = std::array::from_fn(|j| {
            (old[j] & !written[j]) | (((v[j].wrapping_add(add[j]) & given[j]) | fixed[j]) & written[j])
        });
        for j in 0..4 {
            out[4 * j..4 * j + 4].copy_from_slice(&new[j].to_le_bytes());
        }
        at += size;
        cycle += 1;
        if cycle == wl {
            cycle = 0;
            base += cl;
        }
    }
    n
}

/// UNPACK's input, of `BITS`-bit elements, a vector read at a time.
struct Input<'a, const BITS: u32> {
    bytes: &'a [u8],
    /// The elements' sign bit, or 0 for unsigned ones: `(x ^ s) - s` extends
    /// it, whichever.
    sign: u32,
}

impl<'a, const BITS: u32> Input<'a, BITS> {
    #[inline(always)]
    fn new(words: &'a [u32], signed: bool) -> Self {
        Self {
            bytes: bytemuck::cast_slice(words),
            sign: if signed && BITS < 32 { 1 << (BITS - 1) } else { 0 },
        }
    }

    /// `N` elements from byte `at` on (inside, by the caller).
    #[inline(always)]
    fn elements<const M: usize>(&self, at: usize) -> [u32; M] {
        if BITS == 5 {
            let v = v4_5(u16::from_le_bytes([self.bytes[at], self.bytes[at + 1]]));
            return std::array::from_fn(|k| v[k]);
        }
        let step = BITS as usize / 8;
        let b = &self.bytes[at..at + M * step];
        let v: [u32; M] = std::array::from_fn(|k| match BITS {
            32 => u32::from_le_bytes([b[4 * k], b[4 * k + 1], b[4 * k + 2], b[4 * k + 3]]),
            16 => u32::from(u16::from_le_bytes([b[2 * k], b[2 * k + 1]])),
            _ => u32::from(b[k]),
        });
        v.map(|x| (x ^ self.sign).wrapping_sub(self.sign))
    }

    /// The vector at byte `at`, its lanes as UNPACK fills them. V3's w is
    /// the next element, or 0 where the vector ends its quadword of input
    /// (`qbyte`: the input's place in its own); None when it is not here, or
    /// must not be read ahead (not `ahead`).
    #[inline(always)]
    fn vector<const N: usize>(&self, at: usize, (qbyte, ahead): (usize, bool)) -> Option<[u32; 4]> {
        let step = BITS as usize / 8;
        Some(match N {
            1 => [self.elements::<1>(at)[0]; 4],
            2 => {
                let [x, y] = self.elements(at);
                [x, y, x, y]
            }
            3 => {
                let end = at + 3 * step;
                if (qbyte + end).is_multiple_of(16) {
                    let [x, y, z] = self.elements(at);
                    [x, y, z, 0]
                } else if end + step <= self.bytes.len() && ahead {
                    self.elements(at)
                } else {
                    return None;
                }
            }
            _ => self.elements(at),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(vif: &mut Vif, vu: &mut Vu, words: &[u32]) -> usize {
        let mut gif = Gif::default();
        let mut gs = Gs::default();
        vif.write(
            words,
            &mut Direct {
                vu,
                gif: &mut gif,
                gs: &mut gs,
            },
        )
    }

    /// A VIF counting vectors only (VU1 elsewhere).
    struct Count;

    impl VuSink for Count {
        fn write_lanes(&mut self, _: u32, _: [Option<u32>; 4]) {}
        fn write_micro(&mut self, _: u32, _: u32) {}
        fn micro_len(&self) -> u32 {
            0x4000
        }
        fn start(&mut self, _: Option<u32>, _: u16, _: Option<u16>) {}
        fn direct(&mut self, _: u128) {}
        fn values(&self) -> bool {
            false
        }
    }

    /// UNPACKs fed in chunks (vectors at a time, `unpack_words`) do what
    /// they do word by word (`word`): random formats, cycles, modes, masks.
    #[test]
    fn unpacking_in_bulk_is_unpacking_word_by_word() {
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut rand = move |n: u32| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % u64::from(n)) as u32
        };
        for round in 0..400 {
            let (mut slow, mut fast) = (Vif::new(1), Vif::new(1));
            let (mut slow_vu, mut fast_vu) = (Vu::new(1), Vu::new(1));
            let (mut gif, mut gs) = (Gif::default(), Gs::default());
            // The stream, made against the word-by-word VIF.
            let mut stream = Vec::new();
            // Word by word (`write`'s slow path, never its bulk ones).
            let mut push = |w: u32, vif: &mut Vif, vu: &mut Vu, stream: &mut Vec<u32>| {
                if !vif.stalled && !vif.path3_released {
                    let mut d = Direct {
                        vu,
                        gif: &mut gif,
                        gs: &mut gs,
                    };
                    vif.word(w, &mut d);
                    vif.qpos = (vif.qpos + 1) % 4;
                    vif.check_stall();
                }
                stream.push(w);
            };
            for _ in 0..30 {
                let cmd = match rand(8) {
                    0 => 0x0100_0000 | (rand(4) + 1) << 8 | (rand(4) + 1),
                    // MPG (to the end of micro memory, wrapping), DIRECT.
                    6 => 0x4A00_0000 | (rand(8) + 1) << 16 | (0x7F8 + rand(8)),
                    7 => 0x5000_0000 | (rand(3) + 1),
                    1 => 0x0500_0000 | rand(3),
                    2 => 0x2000_0000,
                    3 => 0x3000_0000 | rand(2) << 24,
                    _ => {
                        let unpack = 0x60 | rand(32);
                        // With or without USN (bit 14) and FLG (bit 15).
                        (unpack << 24) | (rand(20) + 1) << 16 | rand(0x1_0000)
                    }
                };
                push(cmd, &mut slow, &mut slow_vu, &mut stream);
                // Its data, random, until it takes commands again.
                while slow.pending != Pending::None {
                    push(rand(u32::MAX), &mut slow, &mut slow_vu, &mut stream);
                }
            }
            // The same stream in random chunks, and to a VIF counting only.
            let mut counted = Vif::new(1);
            let mut at = 0;
            while at < stream.len() {
                let most = if round % 2 == 0 { 12 } else { 90 };
                let n = (rand(most) as usize + 1).min(stream.len() - at);
                feed(&mut fast, &mut fast_vu, &stream[at..at + n]);
                counted.write(&stream[at..at + n], &mut Count);
                at += n;
            }
            assert_eq!(
                postcard::to_allocvec(&slow).unwrap(),
                postcard::to_allocvec(&counted).unwrap(),
                "round {round}: the counting VIF's state differs"
            );
            if let Some(q) =
                (0..slow_vu.data.len() / 16).find(|&q| slow_vu.read_q(q as u32) != fast_vu.read_q(q as u32))
            {
                panic!(
                    "round {round}: quadword {q} differs: {:08x?} word by word, {:08x?} in bulk; stream {:08x?}",
                    slow_vu.read_q(q as u32),
                    fast_vu.read_q(q as u32),
                    &stream[..stream.len().min(80)]
                );
            }
            assert_eq!(slow_vu.micro, fast_vu.micro, "round {round}: micro memory differs");
            assert_eq!(
                postcard::to_allocvec(&slow).unwrap(),
                postcard::to_allocvec(&fast).unwrap(),
                "round {round}: VIF state differs"
            );
        }
    }

    /// A code's IRQ bit stalls the VIF once the code and its data are
    /// done, until STC; ERR's MII masks it.
    #[test]
    fn irq_bits_stall_until_stc() {
        let mut vif = Vif::new(1);
        let mut vu = Vu::new(1);
        // UNPACK V4-32 with its IRQ bit, 1 vector at 10; then STMOD 1.
        let words = [0x0100_0101, 0xEC01_000A, 1, 2, 3, 4, 0x0500_0001];
        assert_eq!(feed(&mut vif, &mut vu, &words), 6);
        assert!(vif.stalled && vif.int && vif.irq);
        assert_eq!(vu.read_q(10), [1, 2, 3, 4]);
        // Stalled, it takes nothing.
        assert_eq!(feed(&mut vif, &mut vu, &words[6..]), 0);
        assert_eq!(vif.mode, 0);
        assert!(vif.resume().is_empty());
        assert!(!vif.stalled && !vif.int);
        assert_eq!(feed(&mut vif, &mut vu, &words[6..]), 1);
        assert_eq!(vif.mode, 1);
        // Masked: neither stall nor interrupt.
        vif.irq = false;
        vif.mask_irq = true;
        assert_eq!(feed(&mut vif, &mut vu, &[0x8000_0000, 0x0500_0002]), 2);
        assert!(!vif.stalled && !vif.irq && vif.mode == 2);
    }

    /// What the console does (ps2autotests' dma/vif): V2 writes x, y, x,
    /// y; V3 the next element as w; STCYCL's WL 0 is 256; STMOD 3 keeps
    /// what it writes in the row; MARK's IRQ bit stalls nothing but sets
    /// MRK; an UNPACK waiting for its data shows in VPS and NUM.
    #[test]
    fn unpack_lanes_cycles_and_registers() {
        let mut vif = Vif::new(0);
        let mut vu = Vu::new(0);
        // UNPACK V2-32 at 0, V3-8 at 1 (bytes 1, 2, 3 and then 4).
        feed(&mut vif, &mut vu, &[0x6401_0000, 7, 8, 0x6A01_0001, 0x0403_0201]);
        assert_eq!(vu.read_q(0), [7, 8, 7, 8]);
        assert_eq!(vu.read_q(1), [1, 2, 3, 4]);
        // STCYCL CL 1, WL 0; STCOL; STMASK all COL; UNPACK S-8 with
        // masks, 256 vectors at 0: one byte of input.
        feed(
            &mut vif,
            &mut vu,
            &[0x0100_0001, 0x3100_0000, 10, 11, 12, 13, 0x2000_0000, 0xAAAA_AAAA],
        );
        feed(&mut vif, &mut vu, &[0x7200_0000, 0]);
        assert_eq!(vu.read_q(0), [10; 4]);
        assert_eq!(vu.read_q(255), [13; 4]);
        // STCYCL 1, 1; STMOD 3; UNPACK V4-32 at 0: the row keeps it.
        feed(&mut vif, &mut vu, &[0x0100_0101, 0x0500_0003, 0x6C01_0000, 1, 2, 3, 4]);
        assert_eq!(vif.row, [1, 2, 3, 4]);
        // MARK with its IRQ bit: no stall, MRK.
        feed(&mut vif, &mut vu, &[0x8700_BEEF]);
        assert!(!vif.stalled && vif.int);
        assert_eq!(vif.read_reg(0).map(|stat| stat & 1 << 6), Some(1 << 6));
        assert_eq!(vif.read_reg(0x30), Some(0xBEEF));
        // UNPACK S-8, 5 vectors, no data yet: VPS 1, NUM 5.
        vif.reset();
        feed(&mut vif, &mut vu, &[0x6205_0000]);
        assert_eq!(vif.read_reg(0).map(|stat| stat & 3), Some(1));
        assert_eq!(vif.read_reg(0x60), Some(5));
    }

    /// A sink that takes no values: VIF1's with VU1 in a thread. It keeps the
    /// words that may be registers' numbers.
    #[derive(Default)]
    struct Counting(Vec<u32>);

    impl VuSink for Counting {
        fn write_lanes(&mut self, _: u32, _: [Option<u32>; 4]) {}
        fn write_micro(&mut self, _: u32, _: u32) {}
        fn micro_len(&self) -> u32 {
            0x4000
        }
        fn start(&mut self, _: Option<u32>, _: u16, _: Option<u16>) {}
        fn direct(&mut self, _: u128) {}
        fn values(&self) -> bool {
            false
        }
        fn unpacked(&mut self, words: &[u32], range: std::ops::Range<usize>, third: Third) {
            match third {
                Third::At(first) => self.0.extend((first..range.end).step_by(4).map(|k| words[k])),
                Third::Any => self.0.extend(&words[range]),
            }
        }
    }

    /// UNPACKs only counted, in one step (`Vif::counted`), leave VIF1 as
    /// the general way does (taken with a diagnostic watching), however the
    /// words are cut.
    #[test]
    fn counted_unpacks_are_the_general_ones() {
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut rand = move |n: u32| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 20) as u32 % n
        };
        for round in 0..400 {
            let mut words = Vec::new();
            for _ in 0..12 {
                let num = if rand(20) == 0 { 0 } else { rand(12) + 1 };
                match rand(6) {
                    0 => words.push(0),
                    1 => words.push(0x0100_0000 | (rand(3) + 1) << 8 | (rand(3) + 1)),
                    2 => words.push(0x0500_0000 | rand(4)),
                    _ => {
                        // Any format but the undefined ones.
                        let kind = [0, 1, 2, 4, 5, 6, 8, 9, 10, 12, 13, 14, 15][rand(13) as usize];
                        words.push(0x6000_0000 | kind << 24 | rand(2) << 28 | num << 16 | rand(0x400) | rand(2) << 15);
                    }
                }
                words.extend((0..rand(60)).map(|_| rand(0x100)));
            }
            let size = if rand(2) == 0 {
                words.len()
            } else {
                rand(40) as usize + 1
            };
            let [counted, general] = [false, true].map(|watched| {
                let (mut vif, mut sink) = (Vif::new(1), Counting::default());
                (vif.base, vif.ofst, vif.tops) = (0x100, 0x80, 0x180);
                // Out of VU1's memory: it sees nothing.
                vif.watch = watched.then_some((0x1_0000, 0x1_0000));
                let taken: usize = words.chunks(size).map(|part| vif.write(part, &mut sink)).sum();
                vif.watch = None;
                (taken, postcard::to_stdvec(&vif).expect("to memory"), vif.qpos, sink.0)
            });
            assert!(counted == general, "round {round}: differs");
        }
    }

    /// V3's w: the next element, or 0 when the vector ends its quadword
    /// of input (ps2autotests' dma/vif/unpack; PCSX2's V3-16 rule).
    #[test]
    fn v3_w_is_the_next_element_within_the_quadword() {
        let mut vif = Vif::new(1);
        let mut vu = Vu::new(1);
        vu.write_q(0, [9; 4], 0xF);
        vu.write_q(1, [9; 4], 0xF);
        vu.write_q(2, [9; 4], 0xF);
        // STCYCL 4,4; UNPACK V3-32, 1 vector at 0 (words 2-4): w is word 5.
        feed(&mut vif, &mut vu, &[0x0100_0404, 0x6801_0000, 1, 2, 3, 7, 0, 0]);
        assert_eq!(vu.read_q(0), [1, 2, 3, 7]);
        // NOP; UNPACK V3-32, 2 vectors at 1 (words 2-4, 5-7): the second
        // ends the quadword, w 0.
        feed(&mut vif, &mut vu, &[0, 0x6802_0001, 1, 2, 3, 4, 5, 6]);
        assert_eq!(vu.read_q(1), [1, 2, 3, 4]);
        assert_eq!(vu.read_q(2), [4, 5, 6, 0]);
    }

    #[test]
    fn unpack_v4_32_and_s_16() {
        let mut vif = Vif::new(1);
        let mut vu = Vu::new(1);
        // STCYCL 1,1; UNPACK V4-32, 2 vectors at 10.
        feed(&mut vif, &mut vu, &[0x0100_0101, 0x6C02_000A, 1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(vu.read_q(10), [1, 2, 3, 4]);
        assert_eq!(vu.read_q(11), [5, 6, 7, 8]);
        // UNPACK S-16 (signed), 3 vectors at 20: 3 halfwords, one padding.
        feed(&mut vif, &mut vu, &[0x6103_0014, 0xFFFF_0001, 0x0000_0002]);
        assert_eq!(vu.read_q(20), [1; 4]);
        assert_eq!(vu.read_q(21), [u32::MAX; 4]);
        assert_eq!(vu.read_q(22), [2; 4]);
        // The VIF takes commands again.
        feed(&mut vif, &mut vu, &[0x0500_0001]);
        assert_eq!(vif.mode, 1);
    }

    #[test]
    fn unpack_v4_5_takes_no_mode() {
        for mode in 0..4 {
            let mut vif = Vif::new(1);
            let mut vu = Vu::new(1);
            // STROW; STMOD; STCYCL 1,1; UNPACK V4-5, 2 vectors at 10.
            feed(&mut vif, &mut vu, &[0x3000_0000, 1000, 2000, 3000, 4000]);
            feed(&mut vif, &mut vu, &[0x0500_0000 | mode, 0x0100_0101]);
            feed(&mut vif, &mut vu, &[0x6F02_000A, 0x7C1F_83E0]);
            assert_eq!(vu.read_q(10), [0, 0xF8, 0, 0x80], "mode {mode}");
            assert_eq!(vu.read_q(11), [0xF8, 0, 0xF8, 0], "mode {mode}");
            assert_eq!(vif.row, [1000, 2000, 3000, 4000], "mode {mode}");
            // Its mask it does take: STMASK, x from the row.
            feed(&mut vif, &mut vu, &[0x2000_0000, 1, 0x7F01_000C, 0x83E0]);
            assert_eq!(vu.read_q(12), [1000, 0xF8, 0, 0x80], "mode {mode}");
        }
    }

    #[test]
    fn double_buffers_wrap_at_the_end_of_memory() {
        let mut vif = Vif::new(1);
        let mut vu = Vu::new(1);
        // A program that ends at once: NOP with the E bit, then NOP.
        vu.micro[..8].copy_from_slice(&0x4000_02FF_8000_033Cu64.to_le_bytes());
        vu.micro[8..16].copy_from_slice(&0x0000_02FF_8000_033Cu64.to_le_bytes());
        // BASE 0x200, OFFSET 0x200: the buffers are 0x200 and 0x400, which
        // TOP, ten bits, wraps to 0.
        feed(&mut vif, &mut vu, &[0x0300_0200, 0x0200_0200, 0x1400_0000]);
        assert_eq!(vu.top, 0x200);
        feed(&mut vif, &mut vu, &[0x1400_0000]);
        assert_eq!(vu.top, 0);
    }

    #[test]
    fn skipping_and_masked_filling() {
        let mut vif = Vif::new(1);
        let mut vu = Vu::new(1);
        // CL 2, WL 1: every other quadword.
        feed(&mut vif, &mut vu, &[0x0100_0102, 0x6C02_0000, 1, 1, 1, 1, 2, 2, 2, 2]);
        assert_eq!(vu.read_q(0), [1; 4]);
        assert_eq!(vu.read_q(2), [2; 4]);
        // CL 1, WL 2 with the mask taking the second vector from the row.
        feed(
            &mut vif,
            &mut vu,
            &[
                0x3000_0000,
                9,
                9,
                9,
                9,
                0x2000_0000,
                0x0000_5500,
                0x0100_0201,
                0x7C02_0010,
                3,
                3,
                3,
                3,
            ],
        );
        assert_eq!(vu.read_q(16), [3; 4]);
        assert_eq!(vu.read_q(17), [9; 4]);
    }
}
