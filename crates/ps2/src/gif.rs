//! The GIF: the GS's front end. Packets come from three paths: VU1's
//! XGKICK (path 1), VIF1's DIRECT (path 2) and DMA channel 2 or its FIFO
//! (path 3). Each starts with a GIF tag (a count of loops, a format and a
//! list of registers); the data that follows becomes GS register writes.
//! The paths keep their own state, since a packet may span transfers.

use crate::gs::{Gs, reg};
use crate::vu::Vu;

#[derive(Clone, Copy, Debug, Default, serde::Serialize, serde::Deserialize)]
struct Path {
    /// Loops left in the current packet (0: a tag is expected).
    nloop: u32,
    nreg: u32,
    regs: u64,
    format: u32,
    /// The register within the loop.
    index: u32,
    eop: bool,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Gif {
    paths: [Path; 3],
    /// Q of the last ST in packed mode, for the next RGBAQ.
    q: u32,
    /// Packets processed, for diagnostics.
    pub packets: [u64; 3],
    /// Quadwords received, by path, for diagnostics.
    #[serde(skip)]
    pub qwords: [u64; 3],
    /// When set (diagnostics): the writes to FRAME_1 and XYOFFSET_1, with
    /// their path and how many commands the GS had recorded before.
    #[serde(skip)]
    pub context_log: Option<Vec<(usize, u8, u64, usize)>>,
    #[serde(skip)]
    path: usize,
    /// Diagnostics: a vertex position (x, y) to look for, and the paths it
    /// came through.
    #[serde(skip)]
    pub find: Option<(u32, u32)>,
    #[serde(skip)]
    pub found: Vec<usize>,
    /// Diagnostics: the GIF tags seen, by path, and how many times each.
    #[serde(skip)]
    pub tag_log: Option<Vec<(usize, u128, u64)>>,
    /// In a `Vu1Engine`: the quadwords received, recorded rather than
    /// sent to the GS (their tags are still read, for where an XGKICK's
    /// packet ends).
    #[serde(skip)]
    pub(crate) capture: Option<crate::vu1q::Stream>,
    /// When the GS is elsewhere (`set_forward`): the quadwords received and
    /// the XGKICKs' ends, for its GIF (`forward_to`); this one only follows
    /// the packets (for the paths' arbitration) and does the GS's SIGNAL,
    /// FINISH and LABEL (for the EE).
    #[serde(skip)]
    forward: Option<crate::vu1q::Stream>,
    /// When the GS is elsewhere: whether nothing that may write GS memory
    /// (a primitive, a transfer's data, VU1's packets) went to it since
    /// the copy of its memory a readback took (`Bus::readback`), so that
    /// the next readback can be served from that copy. False at first.
    #[serde(skip)]
    pub(crate) memory_unchanged: bool,
}

impl Gif {
    /// Whether the path is between packets.
    pub fn idle(&self, path: usize) -> bool {
        self.paths[path].nloop == 0
    }

    /// Whether a path just finished a packet marked as the last (EOP).
    pub fn at_eop(&self, path: usize) -> bool {
        self.paths[path].nloop == 0 && self.paths[path].eop
    }

    /// How many quadwords next on a path the GIF takes whole (`write_bytes`):
    /// the rest of the packet's data when it is IMAGE, or PACKED without
    /// A+D (none of it can write SIGNAL, FINISH or LABEL); else 0.
    pub(crate) fn plain_run(&self, path: usize) -> u32 {
        let p = &self.paths[path];
        if p.nloop == 0 {
            0
        } else if p.format >= 2 {
            p.nloop
        } else if p.format == 0 && !(0..p.nreg).any(|i| (p.regs >> (4 * i)) & 15 == 0xE) {
            p.nloop * p.nreg - p.index
        } else {
            0
        }
    }

    /// Whether `qword`, next on a path, writes the GS's SIGNAL, FINISH or
    /// LABEL.
    pub(crate) fn signals(&self, path: usize, qword: u128) -> bool {
        let p = &self.paths[path];
        p.nloop != 0
            && p.format == 0
            && (p.regs >> (4 * p.index)) & 15 == 0xE
            && matches!((qword >> 64) as u8, reg::SIGNAL | reg::FINISH | reg::LABEL)
    }

    /// Whether the GS is elsewhere: see `forward`. Starting, or stopping,
    /// drops what was kept.
    pub fn set_forward(&mut self, on: bool) {
        self.forward = on.then(crate::vu1q::Stream::default);
    }

    pub fn forwards(&self) -> bool {
        self.forward.is_some()
    }

    /// What this GIF received since the last call (see `forward`), added to
    /// `out`, for `replay_forwarded` elsewhere.
    pub fn forward_to(&mut self, out: &mut Vec<u8>) {
        if let Some(f) = self.forward.as_mut() {
            f.drain_into(out);
        }
    }

    /// Quadwords on a path, as bytes (from VU1's engine).
    pub fn write_bytes(&mut self, path: usize, bytes: &[u8], gs: &mut Gs) {
        if self.forward.is_none()
            && let Some(c) = self.capture.as_mut()
        {
            // Recorded: in one go too.
            c.path_bytes(path, bytes);
            self.skip_bytes(path, bytes);
            return;
        }
        let Some(f) = self.forward.as_mut() else {
            let qwords = bytes.as_chunks::<16>().0;
            if gs.dump.is_some() {
                // Recording a dump: each quadword through `write`.
                for q in qwords {
                    self.write(path, u128::from_le_bytes(*q), gs);
                }
                return;
            }
            let mut k = 0;
            while k < qwords.len() {
                // PACKED data: the packet's quadwords in this
                // run in one loop, as `write` takes them (megabytes a
                // frame from VU1, in the GS's worker).
                let p = self.paths[path];
                if p.nloop != 0 && p.format == 0 {
                    let n = ((p.nloop * p.nreg - p.index) as usize).min(qwords.len() - k);
                    self.path = path;
                    self.qwords[path] += n as u64;
                    // Vertices, whole ones: in a loop of their own.
                    let vertices = p.nreg == 3 && matches!(p.regs & 0xFFF, 0x412 | 0x512) && p.index == 0;
                    if vertices && n >= 3 && self.find.is_none() && !gs.watched() {
                        let n = n - n % 3;
                        gs.packed_vertices(&qwords[k..k + n], p.regs & 0xF00 == 0x400, &mut self.q);
                        Self::advance_by(&mut self.paths[path], n as u32);
                        k += n;
                        continue;
                    }
                    for q in &qwords[k..k + n] {
                        let p = &mut self.paths[path];
                        let desc = ((p.regs >> (4 * p.index)) & 15) as u8;
                        Self::advance(p);
                        self.packed(desc, u128::from_le_bytes(*q), gs);
                    }
                    k += n;
                    continue;
                }
                // IMAGE data: the packet's in this run, as
                // `write` takes them.
                if p.nloop != 0 && p.format >= 2 {
                    let n = (p.nloop as usize).min(qwords.len() - k);
                    self.path = path;
                    self.qwords[path] += n as u64;
                    self.paths[path].nloop -= n as u32;
                    gs.write_images(&qwords[k..k + n]);
                    k += n;
                    continue;
                }
                // A register list of texture coordinates and positions, in
                // turn, two of each a loop.
                if p.nloop != 0
                    && p.format == 1
                    && p.nreg == 4
                    && p.regs & 0xFFFF == 0x5353
                    && p.index == 0
                    && !gs.watched()
                {
                    let n = (2 * p.nloop as usize).min(qwords.len() - k);
                    self.path = path;
                    self.qwords[path] += n as u64;
                    gs.listed_vertices(&qwords[k..k + n]);
                    Self::advance_by(&mut self.paths[path], 2 * n as u32);
                    k += n;
                    continue;
                }
                self.write(path, u128::from_le_bytes(qwords[k]), gs);
                k += 1;
            }
            return;
        };
        f.path_bytes(path, bytes);
        self.follow_bytes(path, bytes, &mut |r, v| gs.write_reg(r, v));
    }

    /// A copy following the same packets, sending nothing (see `scan`).
    pub(crate) fn follower(&self) -> Gif {
        Gif {
            paths: self.paths,
            ..Gif::default()
        }
    }

    /// Follows quadwords on a path, as bytes, as `write_bytes` does, the
    /// GS's SIGNAL, FINISH and LABEL writes found going to `out` as `REG`
    /// records (`vu1q`): VU1's engine, its data going to the GS directly.
    pub(crate) fn scan(&mut self, path: usize, bytes: &[u8], out: &mut crate::vu1q::Stream) {
        self.follow_bytes(path, bytes, &mut |r, v| out.reg(path, r, v));
    }

    /// As `scan`, quadwords as words, each write given to `ad`.
    pub(crate) fn follow_words(&mut self, path: usize, words: &[u32], ad: &mut impl FnMut(u8, u64)) {
        let qwords = words.as_chunks::<4>().0;
        let q = |k: usize| qwords[k].iter().rev().fold(0u128, |a, &x| a << 32 | u128::from(x));
        self.follow_run(path, qwords.len(), q, ad);
    }

    fn follow_bytes(&mut self, path: usize, bytes: &[u8], ad: &mut impl FnMut(u8, u64)) {
        let qwords = bytes.as_chunks::<16>().0;
        self.follow_run(path, qwords.len(), |k| u128::from_le_bytes(qwords[k]), ad);
    }

    /// Follows `len` quadwords on a path, `q` giving each.
    fn follow_run(&mut self, path: usize, len: usize, q: impl Fn(usize) -> u128, ad: &mut impl FnMut(u8, u64)) {
        self.path = path;
        self.qwords[path] += len as u64;
        let mut k = 0;
        while k < len {
            let p = &mut self.paths[path];
            if p.nloop != 0 && p.format >= 2 {
                // IMAGE data, passed whole.
                let n = (p.nloop as usize).min(len - k);
                p.nloop -= n as u32;
                k += n;
                self.memory_unchanged = false;
                continue;
            }
            if p.nloop != 0 && p.format == 0 && !(0..p.nreg).any(|i| (p.regs >> (4 * i)) & 15 == 0xE) {
                // PACKED data without A+D: nothing to see in it, passed
                // whole too (megabytes a frame from VU1).
                let n = (p.nloop as usize * p.nreg as usize - p.index as usize).min(len - k);
                Self::advance_by(p, n as u32);
                k += n;
                self.memory_unchanged = false;
                continue;
            }
            self.follow(path, q(k), ad);
            k += 1;
        }
    }

    /// The GS elsewhere: a quadword's place in its packet, and the GS's
    /// registers the EE sees (SIGNAL, FINISH, LABEL: A+D only).
    fn follow(&mut self, path: usize, qword: u128, ad: &mut impl FnMut(u8, u64)) {
        let p = &mut self.paths[path];
        if p.nloop == 0 {
            self.packets[path] += 1;
            Self::tag(p, qword);
            return;
        }
        match p.format {
            0 => {
                let desc = ((p.regs >> (4 * p.index)) & 15) as u8;
                Self::advance(p);
                if desc != 0xE {
                    // A vertex's register: it may draw.
                    self.memory_unchanged = false;
                    return;
                }
                let (r, v) = ((qword >> 64) as u8, qword as u64);
                match r {
                    reg::SIGNAL | reg::FINISH | reg::LABEL => ad(r, v),
                    // A readback's registers, for the GS here to ask for
                    // its data (`Gs::local_to_host`); other transfers
                    // write GS memory.
                    reg::BITBLTBUF | reg::TRXPOS | reg::TRXREG => ad(r, v),
                    reg::TRXDIR if v & 3 == 1 => ad(r, v),
                    reg::TRXDIR | reg::XYZ2 | reg::XYZF2 | reg::XYZ3 | reg::XYZF3 => self.memory_unchanged = false,
                    _ => {}
                }
            }
            1 => {
                self.memory_unchanged = false;
                for _ in 0..2 {
                    if p.nloop == 0 {
                        break;
                    }
                    Self::advance(p);
                }
            }
            _ => {
                self.memory_unchanged = false;
                p.nloop -= 1;
            }
        }
    }

    /// One quadword on a path (0, 1, 2 for paths 1, 2, 3).
    pub fn write(&mut self, path: usize, qword: u128, gs: &mut Gs) {
        self.path = path;
        self.qwords[path] += 1;
        if let Some(f) = self.forward.as_mut() {
            f.path(path, qword);
            self.follow(path, qword, &mut |r, v| gs.write_reg(r, v));
            return;
        }
        if let Some(c) = self.capture.as_mut() {
            c.path(path, qword);
            Self::skip(&mut self.paths[path], qword);
            return;
        }
        if let Some(d) = gs.dump.as_mut() {
            d.qword(path, qword, self.paths[path].nloop == 0);
        }
        if self.paths[path].nloop == 0
            && let Some(log) = self.tag_log.as_mut()
        {
            // The tag without its loop count (to fold repeats).
            let key = qword & !0x7FFF;
            if let Some(e) = log.iter_mut().find(|(q, k, _)| *q == path && *k == key) {
                e.2 += 1;
            } else if log.len() < 256 {
                log.push((path, key, 1));
            }
        }
        let p = &mut self.paths[path];
        if p.nloop == 0 {
            self.packets[path] += 1;
            // Each tag starts with a Q of 1 (EE User's Manual, 7.2.2): The
            // Lost Frontier's copy of its picture to the screen counts on it.
            self.q = 1f32.to_bits();
            if let Some(prim) = Self::tag(p, qword) {
                gs.write_reg(reg::PRIM, prim);
            }
            return;
        }
        match p.format {
            0 => {
                let desc = ((p.regs >> (4 * p.index)) & 15) as u8;
                Self::advance(p);
                self.packed(desc, qword, gs);
            }
            1 => {
                // REGLIST: two registers per quadword.
                for half in 0..2 {
                    let p = &mut self.paths[path];
                    if p.nloop == 0 {
                        break;
                    }
                    let desc = ((p.regs >> (4 * p.index)) & 15) as u8;
                    Self::advance(p);
                    let data = (qword >> (64 * half)) as u64;
                    if desc != 0xE && desc != 0xF {
                        gs.write_reg(desc, data);
                    }
                }
            }
            _ => {
                // IMAGE: transfer data.
                p.nloop -= 1;
                gs.write_image(qword);
            }
        }
    }

    /// A tag: the packet's loops, format and registers; the PRIM it sets,
    /// if any (PACKED only).
    fn tag(p: &mut Path, qword: u128) -> Option<u64> {
        let lo = qword as u64;
        p.nloop = (lo & 0x7FFF) as u32;
        p.eop = lo & 0x8000 != 0;
        p.format = ((lo >> 58) & 3) as u32;
        p.nreg = match ((lo >> 60) & 15) as u32 {
            0 => 16,
            n => n,
        };
        p.regs = (qword >> 64) as u64;
        p.index = 0;
        // PRE: the PRIM field goes to PRIM, in PACKED mode only (REGLIST
        // and IMAGE ignore it: TOCA Race Driver 2's text, sent in REGLIST
        // after a PRIM write of its own, has PRE set with a PRIM of 0).
        (lo & (1 << 46) != 0 && p.format == 0).then_some((lo >> 47) & 0x7FF)
    }

    /// Where a quadword leaves its path, as `write` would, writing nothing.
    fn skip(p: &mut Path, qword: u128) {
        if p.nloop == 0 {
            Self::tag(p, qword);
            return;
        }
        match p.format {
            0 => Self::advance(p),
            1 => {
                for _ in 0..2 {
                    if p.nloop == 0 {
                        break;
                    }
                    Self::advance(p);
                }
            }
            _ => p.nloop -= 1,
        }
    }

    /// `skip` for all of `bytes`' quadwords, on a path (counted as `write`
    /// counts them).
    fn skip_bytes(&mut self, path: usize, bytes: &[u8]) {
        let qwords = bytes.as_chunks::<16>().0;
        self.path = path;
        self.qwords[path] += qwords.len() as u64;
        let p = &mut self.paths[path];
        let mut k = 0;
        while k < qwords.len() {
            let left = qwords.len() - k;
            // What is left of the packet, passed whole.
            if p.nloop != 0 && p.format == 0 {
                let n = ((p.nloop * p.nreg - p.index) as usize).min(left);
                Self::advance_by(p, n as u32);
                k += n;
            } else if p.nloop != 0 && p.format >= 2 {
                let n = (p.nloop as usize).min(left);
                p.nloop -= n as u32;
                k += n;
            } else {
                Self::skip(p, u128::from_le_bytes(qwords[k]));
                k += 1;
            }
        }
    }

    /// How many quadwords an XGKICK at `addr` sends, from a path between
    /// packets: up to the end of the first packet marked last (EOP), at
    /// most `limit`.
    fn packets_len(vu: &Vu, addr: u32, limit: u32) -> u32 {
        let mut n: u32 = 0;
        while n < limit {
            let w = vu.read_q(addr.wrapping_add(n));
            let lo = u64::from(w[0]) | u64::from(w[1]) << 32;
            let nloop = (lo & 0x7FFF) as u32;
            let nreg = match ((lo >> 60) & 15) as u32 {
                0 => 16,
                r => r,
            };
            n += 1 + match (lo >> 58) & 3 {
                0 => nloop * nreg,
                1 => (nloop * nreg).div_ceil(2),
                _ => nloop,
            };
            if lo & 0x8000 != 0 {
                break;
            }
        }
        n.min(limit)
    }

    /// VU1's GIF data up to its engine's batch `upto` (from `first`) goes
    /// to the GS here (see `vu1q::rec::VU1`), when it is elsewhere;
    /// `still`: none of it writes GS memory.
    pub(crate) fn forward_vu1(&mut self, first: u32, upto: u32, still: bool) {
        if let Some(f) = self.forward.as_mut() {
            f.vu1(first, upto);
            self.memory_unchanged &= still;
        }
    }

    /// An XGKICK's packet has ended: path 1 starts afresh.
    pub fn end_kick(&mut self) {
        self.paths[0] = Path::default();
        if let Some(f) = self.forward.as_mut() {
            f.kick_end();
        }
    }

    fn advance(p: &mut Path) {
        p.index += 1;
        if p.index >= p.nreg {
            p.index = 0;
            p.nloop -= 1;
        }
    }

    /// `advance` `n` times, in PACKED mode (`n` within the packet).
    fn advance_by(p: &mut Path, n: u32) {
        let left = p.nloop * p.nreg - p.index - n;
        p.nloop = left.div_ceil(p.nreg);
        p.index = p.nloop * p.nreg - left;
    }

    /// A PACKED register write.
    fn packed(&mut self, desc: u8, q: u128, gs: &mut Gs) {
        let w = |k: u32| ((q >> (32 * k)) as u32) as u64;
        if self.find.is_some()
            && matches!(desc, 4 | 5)
            && self.find == Some(((w(0) & 0xFFFF) as u32, (w(1) & 0xFFFF) as u32))
        {
            self.found.push(self.path);
        }
        match desc {
            0x0 => gs.write_reg(reg::PRIM, w(0) & 0x7FF),
            0x1 => {
                let rgba = (w(0) & 0xFF) | (w(1) & 0xFF) << 8 | (w(2) & 0xFF) << 16 | (w(3) & 0xFF) << 24;
                gs.write_reg(reg::RGBAQ, rgba | u64::from(self.q) << 32);
            }
            0x2 => {
                self.q = w(2) as u32;
                gs.write_reg(reg::ST, w(0) | w(1) << 32);
            }
            0x3 => gs.write_reg(reg::UV, (w(0) & 0x3FFF) | (w(1) & 0x3FFF) << 16),
            0x4 => {
                let adc = w(3) & (1 << 15) != 0;
                let v = (w(0) & 0xFFFF)
                    | (w(1) & 0xFFFF) << 16
                    | ((w(2) >> 4) & 0xFF_FFFF) << 32
                    | ((w(3) >> 4) & 0xFF) << 56;
                gs.write_reg(if adc { reg::XYZF3 } else { reg::XYZF2 }, v);
            }
            0x5 => {
                let adc = w(3) & (1 << 15) != 0;
                let v = (w(0) & 0xFFFF) | (w(1) & 0xFFFF) << 16 | w(2) << 32;
                gs.write_reg(if adc { reg::XYZ3 } else { reg::XYZ2 }, v);
            }
            0xA => gs.write_reg(reg::FOG, ((w(3) >> 4) & 0xFF) << 56),
            0xE => {
                let r = (w(2) & 0xFF) as u8;
                if let Some(log) = self.context_log.as_mut()
                    && matches!(
                        r,
                        reg::FRAME_1 | reg::XYOFFSET_1 | reg::TEX0_1 | reg::TEX2_1 | reg::ZBUF_1 | reg::TEST_1
                    )
                {
                    log.push((self.path, r, q as u64, gs.commands().len()));
                }
                gs.write_reg(r, q as u64);
            }
            0xF => {}
            // TEX0 in a packed list: logged with the context (diagnostics).
            0x6 => {
                if let Some(log) = self.context_log.as_mut() {
                    log.push((self.path, reg::TEX0_1, q as u64, gs.commands().len()));
                }
                gs.write_reg(desc, q as u64);
            }
            _ => gs.write_reg(desc, q as u64),
        }
    }

    /// XGKICK: path 1, from VU1's memory at `addr` (in quadwords), until
    /// the end of a packet marked as the last (EOP).
    /// Sends the packet at `addr` of VU1's memory: returns its quadwords.
    pub fn kick_path1(&mut self, vu: &Vu, addr: u32, gs: &mut Gs) -> u32 {
        let limit = vu.data.len() as u32 / 16 * 4;
        if self.capture.is_some() && self.paths[0].nloop == 0 {
            // Recording: the packets' lengths from their tags alone, then
            // their bytes in one go (as many quadwords as the loop below
            // would take).
            let n = Self::packets_len(vu, addr, limit);
            let qwords = vu.data.len() as u32 / 16;
            let c = self.capture.as_mut().expect("recording");
            let mut left = n;
            let mut at = addr % qwords;
            while left > 0 {
                let k = left.min(qwords - at);
                c.path_bytes(0, &vu.data[at as usize * 16..(at + k) as usize * 16]);
                left -= k;
                at = (at + k) % qwords;
            }
            c.kick_end();
            self.qwords[0] += u64::from(n);
            self.end_kick();
            return n;
        }
        let mut a = addr;
        for _ in 0..limit {
            let w = vu.read_q(a);
            a = a.wrapping_add(1);
            let q = w
                .iter()
                .enumerate()
                .fold(0u128, |acc, (k, &x)| acc | u128::from(x) << (32 * k));
            self.write(0, q, gs);
            let p = &self.paths[0];
            if p.nloop == 0 && p.eop {
                break;
            }
        }
        if let Some(c) = self.capture.as_mut() {
            c.kick_end();
        }
        self.end_kick();
        a.wrapping_sub(addr)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Following a stream in runs (PACKED data without A+D skipped whole)
    /// sees the same A+D writes, and leaves the same paths, as following it
    /// a quadword at a time; and so does sending it to a GS in runs.
    #[test]
    fn follow_runs_as_quadwords() {
        let mut seed = 7u64;
        let mut rnd = |n: u64| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) % n
        };
        for _ in 0..2000 {
            let mut stream: Vec<u128> = Vec::new();
            for _ in 0..1 + rnd(6) {
                let nloop = rnd(5) as u128;
                let format = [0, 0, 0, 1, 2][rnd(5) as usize] as u128;
                let nreg = rnd(16) as u128;
                let mut regs = 0u128;
                for i in 0..16 {
                    let r = if rnd(6) == 0 { 0xE } else { rnd(14) as u128 + 1 };
                    regs |= r << (4 * i);
                }
                stream.push(nloop | format << 58 | nreg << 60 | regs << 64);
                let n = match format {
                    0 => nloop * if nreg == 0 { 16 } else { nreg },
                    1 => (nloop * if nreg == 0 { 16 } else { nreg }).div_ceil(2),
                    _ => nloop,
                };
                for _ in 0..n {
                    let r = [reg::SIGNAL, reg::FINISH, reg::LABEL, 0x10][rnd(4) as usize];
                    stream.push(u128::from(r) << 64 | u128::from(rnd(1 << 30)));
                }
            }
            let (mut one, mut runs) = (Gif::default(), Gif::default());
            let (mut seen_one, mut seen_runs) = (Vec::new(), Vec::new());
            for &q in &stream {
                one.follow(0, q, &mut |r, v| seen_one.push((r, v)));
            }
            let mut k = 0;
            while k < stream.len() {
                let n = (1 + rnd(9) as usize).min(stream.len() - k);
                let bytes: Vec<u8> = stream[k..k + n].iter().flat_map(|q| q.to_le_bytes()).collect();
                runs.follow_bytes(0, &bytes, &mut |r, v| seen_runs.push((r, v)));
                k += n;
            }
            assert_eq!(seen_one, seen_runs);
            // Sent to a GS: the same, in runs or a quadword at a time.
            let (mut gif_one, mut gif_runs) = (Gif::default(), Gif::default());
            let (mut gs_one, mut gs_runs) = (Gs::default(), Gs::default());
            for &q in &stream {
                gif_one.write(0, q, &mut gs_one);
            }
            let mut k = 0;
            while k < stream.len() {
                let n = (1 + rnd(9) as usize).min(stream.len() - k);
                let bytes: Vec<u8> = stream[k..k + n].iter().flat_map(|q| q.to_le_bytes()).collect();
                gif_runs.write_bytes(0, &bytes, &mut gs_runs);
                k += n;
            }
            let state = |gif: &Gif, gs: &Gs| postcard::to_stdvec(&(gif, gs)).expect("to memory");
            assert!(state(&gif_one, &gs_one) == state(&gif_runs, &gs_runs));
            let (a, b) = (one.paths[0], runs.paths[0]);
            assert_eq!(
                (a.nloop, a.nreg, a.regs, a.format, a.index, a.eop),
                (b.nloop, b.nreg, b.regs, b.format, b.index, b.eop)
            );
        }
    }

    /// Image data sent to a recording GS in runs (`Gs::write_images`)
    /// records the same pixels, and leaves the same transfer, as a quadword
    /// at a time: transfers of every width, in packets cut anywhere, some
    /// longer than the transfer.
    #[test]
    fn images_in_runs_as_quadwords() {
        let mut seed = 11u64;
        let mut rnd = |n: u64| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) % n
        };
        for _ in 0..1000 {
            let psm = [0x00u64, 0x01, 0x02, 0x0A, 0x13, 0x14][rnd(6) as usize];
            let (w, h) = (1 + rnd(40), 1 + rnd(12));
            let ad = |r: u8, v: u64| u128::from(r) << 64 | u128::from(v);
            let mut stream = vec![
                4 | 1u128 << 60 | 0xEu128 << 64,
                ad(reg::BITBLTBUF, rnd(64) << 32 | (1 + rnd(4)) << 48 | psm << 56),
                ad(reg::TRXPOS, rnd(64) << 32 | rnd(64) << 48),
                ad(reg::TRXREG, w | h << 32),
                ad(reg::TRXDIR, 0),
            ];
            for _ in 0..1 + rnd(4) {
                let nloop = 1 + rnd(40);
                stream.push(u128::from(nloop) | 2u128 << 58);
                for _ in 0..nloop {
                    stream.push(u128::from(rnd(1 << 62)) << 64 | u128::from(rnd(1 << 62)) << 2);
                }
            }
            let mut gs_one = Gs::default();
            gs_one.rendering = crate::gs::Rendering::Record;
            let mut gs_runs = Gs::default();
            gs_runs.rendering = crate::gs::Rendering::Record;
            let (mut gif_one, mut gif_runs) = (Gif::default(), Gif::default());
            for &q in &stream {
                gif_one.write(0, q, &mut gs_one);
            }
            let mut k = 0;
            while k < stream.len() {
                let n = (1 + rnd(30) as usize).min(stream.len() - k);
                let bytes: Vec<u8> = stream[k..k + n].iter().flat_map(|q| q.to_le_bytes()).collect();
                gif_runs.write_bytes(0, &bytes, &mut gs_runs);
                k += n;
            }
            let state = |gif: &Gif, gs: &Gs| postcard::to_stdvec(&(gif, gs)).expect("to memory");
            assert!(state(&gif_one, &gs_one) == state(&gif_runs, &gs_runs));
            assert_eq!(gs_one.take_commands().commands, gs_runs.take_commands().commands);
        }
    }

    /// Recording an XGKICK reads only the tags: the same quadwords as
    /// sending them one by one.
    #[test]
    fn recorded_kick_lengths() {
        let tag = |nloop: u128, eop: bool, format: u128, nreg: u128| {
            nloop | u128::from(eop) << 15 | format << 58 | nreg << 60 | 0x1111_1111_1111_1111u128 << 64
        };
        let packets = [
            tag(2, false, 0, 3),
            tag(3, false, 1, 3),
            tag(0, false, 2, 0),
            tag(4, false, 2, 1),
            tag(1, true, 0, 0),
        ];
        let mut vu = Vu::new(1);
        let qwords = (vu.data.len() / 16) as u32;
        for start in [0x10, qwords - 7] {
            let mut at = start;
            let mut put = |q: u128| {
                let a = (at % qwords) as usize * 16;
                vu.data[a..a + 16].copy_from_slice(&q.to_le_bytes());
                at += 1;
            };
            for (k, &t) in packets.iter().enumerate() {
                put(t);
                let data = [6, 5, 0, 4, 16][k];
                for d in 0..data {
                    put(0x10 + d);
                }
            }
            let mut gs = Gs::default();
            let mut sent = Gif::default();
            let n = sent.kick_path1(&vu, start, &mut gs);
            let mut recorded = Gif {
                capture: Some(crate::vu1q::Stream::default()),
                ..Gif::default()
            };
            assert_eq!(recorded.kick_path1(&vu, start, &mut gs), n);
            assert_eq!(n, 5 + 6 + 5 + 4 + 16);
            assert!(recorded.idle(0));
        }
    }

    /// Path 3's quadwords in chunks (`write_bytes`, DMA in bulk) do what
    /// they do one by one: here, and forwarded to a GS elsewhere.
    #[test]
    fn bytes_are_quadwords() {
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut rand = move |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        for round in 0..50 {
            // Packets: PACKED (A+D to SIGNAL, FINISH, LABEL and others among
            // them), REGLIST, IMAGE.
            let mut q = Vec::new();
            for _ in 0..12 {
                let nloop = rand(6) as u128;
                let format = rand(3) as u128;
                let nreg = rand(4) as u128 + 1;
                let regs = (0..nreg).fold(0u128, |a, k| {
                    a | u128::from([0xE, 0xE, 0x1, 0x5][rand(4) as usize] as u8) << (4 * k)
                });
                q.push(nloop | (rand(2) as u128) << 15 | format << 58 | nreg << 60 | regs << 64);
                let words = match format {
                    0 => nloop * nreg,
                    1 => (nloop * nreg).div_ceil(2),
                    _ => nloop,
                };
                for _ in 0..words {
                    let r = [reg::SIGNAL, reg::FINISH, reg::LABEL, reg::RGBAQ][rand(4) as usize];
                    q.push(u128::from(rand(u64::MAX)) | u128::from(r) << 64 | u128::from(rand(u64::MAX)) << 72);
                }
            }
            let bytes: Vec<u8> = q.iter().flat_map(|q| q.to_le_bytes()).collect();
            for forward in [false, true] {
                let (mut one, mut bulk) = (Gif::default(), Gif::default());
                one.set_forward(forward);
                bulk.set_forward(forward);
                let (mut one_gs, mut bulk_gs) = (Gs::default(), Gs::default());
                for &x in &q {
                    one.write(2, x, &mut one_gs);
                }
                let mut at = 0;
                while at < q.len() {
                    let n = (rand(9) as usize + 1).min(q.len() - at);
                    bulk.write_bytes(2, &bytes[16 * at..16 * (at + n)], &mut bulk_gs);
                    at += n;
                }
                let state = |g: &Gif, gs: &Gs| (postcard::to_allocvec(g).unwrap(), postcard::to_allocvec(gs).unwrap());
                assert!(
                    state(&one, &one_gs) == state(&bulk, &bulk_gs),
                    "round {round}, forward {forward}: differs"
                );
                if forward {
                    // The GS elsewhere gets the same.
                    let replay = |g: &mut Gif| {
                        let mut records = Vec::new();
                        g.forward_to(&mut records);
                        let (mut gif, mut gs) = (Gif::default(), Gs::default());
                        crate::vu1q::replay_forwarded(
                            &records,
                            &mut gif,
                            &mut gs,
                            &mut |_, _| Ok(Vec::new()),
                            &mut |_| {},
                        )
                        .unwrap();
                        state(&gif, &gs)
                    };
                    assert!(
                        replay(&mut one) == replay(&mut bulk),
                        "round {round}: forwarded differs"
                    );
                }
            }
        }
    }

    /// Recording in runs (DIRECT's data) records the same, and leaves the
    /// packets the same, as a quadword at a time: packets of every kind, cut
    /// anywhere.
    #[test]
    fn recorded_runs_are_quadwords() {
        let mut seed = 0x1234_5678_9ABC_DEF1u64;
        let mut rand = move |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        for _ in 0..500 {
            let mut bytes = Vec::new();
            for _ in 0..1 + rand(8) {
                let (nloop, format, nreg) = (rand(7), rand(4), rand(16));
                let nregs = if nreg == 0 { 16 } else { nreg };
                bytes.extend((nloop | rand(2) << 15 | format << 58 | nreg << 60).to_le_bytes());
                bytes.extend(rand(u64::MAX).to_le_bytes());
                let n = match format {
                    0 => nloop * nregs,
                    1 => (nloop * nregs).div_ceil(2),
                    _ => nloop,
                };
                bytes.extend((0..2 * n).flat_map(|_| rand(u64::MAX).to_le_bytes()));
            }
            let recording = || Gif {
                capture: Some(crate::vu1q::Stream::default()),
                ..Gif::default()
            };
            let (mut one, mut runs, mut gs) = (recording(), recording(), Gs::default());
            for q in bytes.as_chunks::<16>().0 {
                one.write(1, u128::from_le_bytes(*q), &mut gs);
            }
            let mut rest = &bytes[..];
            while !rest.is_empty() {
                let (now, later) = rest.split_at((16 * (1 + rand(20) as usize)).min(rest.len()));
                runs.write_bytes(1, now, &mut gs);
                rest = later;
            }
            let records = |g: &mut Gif| g.capture.as_mut().expect("recording").take();
            assert!(records(&mut one) == records(&mut runs));
            let state = |g: &Gif| postcard::to_stdvec(g).expect("to memory");
            assert!(state(&one) == state(&runs));
        }
    }

    /// Vertices taken many at a time (`packed_vertices`, `listed_vertices`)
    /// queue and record what they do a register at a time, in every kind of
    /// primitive, and from any vertex.
    #[test]
    fn vertices_in_runs() {
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut rand = move |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        for round in 0..300 {
            // The scissor and FOG, by A+D.
            let mut q = vec![
                3 | 1 << 60 | 0xEu128 << 64,
                500 << 16 | 300 << 48 | u128::from(reg::SCISSOR_1) << 64,
                u128::from(rand(256)) << 56 | u128::from(reg::FOG) << 64,
                1 | u128::from(reg::PRMODECONT) << 64,
            ];
            for _ in 0..6 {
                let nloop = u128::from(rand(12));
                let (format, nreg, regs) = [(0u128, 3u128, 0x412u128), (0, 3, 0x512), (1, 4, 0x5353)][rand(3) as usize];
                let prim = u128::from(rand(8)) | 0x10;
                q.push(nloop | 1 << 46 | prim << 47 | format << 58 | nreg << 60 | regs << 64);
                // Positions about the screen, near each other at times.
                let mut at =
                    || u128::from([0, 4096, 8192, 50_000][rand(4) as usize] + rand(64) * [1, 16][rand(2) as usize]);
                let mut xy = || (at(), at());
                for _ in 0..nloop {
                    if format == 0 {
                        q.push(u128::from(seed_word(&mut xy)) | 0x3F80_0000 << 64);
                        q.push(u128::from(seed_word(&mut xy)) & 0xFF_0000_00FF | 0x80 << 64 | 0x7F << 96);
                        let (x, y) = xy();
                        let adc = u128::from(x & 7 == 0);
                        q.push(x | y << 32 | 0x1234_5670 << 64 | adc << 111 | 0xAB0 << 96);
                    } else {
                        for _ in 0..2 {
                            let ((u, v), (x, y)) = (xy(), xy());
                            q.push(u | v << 16 | (x | y << 16 | 99 << 32) << 64);
                        }
                    }
                }
            }
            let bytes: Vec<u8> = q.iter().flat_map(|q| q.to_le_bytes()).collect();
            let (record, stream) = (crate::gs::Rendering::Record, crate::gs::Rendering::Stream);
            let run = |sizes: &mut dyn FnMut() -> usize, bulk: bool, rendering| {
                let (mut gif, mut gs) = (Gif::default(), Gs::default());
                gs.rendering = rendering;
                let mut at = 0;
                while at < q.len() {
                    let n = sizes().min(q.len() - at);
                    if bulk {
                        gif.write_bytes(2, &bytes[16 * at..16 * (at + n)], &mut gs);
                    } else {
                        q[at..at + n].iter().for_each(|&x| gif.write(2, x, &mut gs));
                    }
                    at += n;
                }
                let state = (
                    postcard::to_allocvec(&gif).unwrap(),
                    postcard::to_allocvec(&gs).unwrap(),
                );
                (state, gs.take_commands())
            };
            let one = run(&mut || 1, false, record);
            let all = run(&mut || usize::MAX, true, record);
            let strips = run(&mut || usize::MAX, true, stream);
            let mut k = round;
            let mut sizes = || {
                k = (k * 5 + 3) % 17;
                k + 1
            };
            let some = run(&mut sizes, true, record);
            let some_strips = run(&mut sizes, true, stream);
            for (bulk, how) in [
                (all, "all"),
                (some, "some"),
                (strips, "all (strips)"),
                (some_strips, "some (strips)"),
            ] {
                assert!(one.0 == bulk.0, "round {round}, {how} at once: the state differs");
                assert!(
                    one.1.commands == bulk.1.single_draws() && one.1.sets == bulk.1.sets,
                    "round {round}, {how} at once: the draws differ"
                );
            }
        }
    }

    fn seed_word(xy: &mut impl FnMut() -> (u128, u128)) -> u64 {
        let (x, y) = xy();
        ((x * 0x9E37) ^ (y << 32)) as u64
    }

    #[test]
    fn packed_sprite() {
        let mut gs = Gs::default();
        gs.write_reg(reg::FRAME_1, 1 << 16);
        gs.write_reg(reg::SCISSOR_1, (63 << 16) | (63 << 48));
        gs.write_reg(reg::PRMODECONT, 1);
        let mut gif = Gif::default();
        // NLOOP 1, EOP, PRE with PRIM = sprite, 3 registers: RGBAQ, XYZ2, XYZ2.
        let tag = 1 | (1 << 15) | (1 << 46) | (6u128 << 47) | (3u128 << 60) | ((0x551u128) << 64);
        gif.write(2, tag, &mut gs);
        gif.write(2, 0x40 << 96 | 0x30 << 64 | 0x20 << 32 | 0x10, &mut gs);
        gif.write(2, (16 << 32) | 16, &mut gs);
        gif.write(2, (48 << 32) | 48, &mut gs);
        assert!(gif.idle(2));
        assert_eq!(gs.mem.read(0, 0, 1, 1, 1), 0x4030_2010);
        assert_eq!(gs.mem.read(0, 0, 1, 3, 3), 0);
    }

    /// A tag resets the Q an RGBAQ takes: 1 until the tag's first ST.
    #[test]
    fn tags_reset_q() {
        let (mut gs, mut gif) = (Gs::default(), Gif::default());
        let tag = |regs: u128, nreg: u128| 1 | nreg << 60 | regs << 64;
        let q = |gs: &Gs| (gs.regs[usize::from(reg::RGBAQ)] >> 32) as u32;
        for qword in [tag(0x12, 2), u128::from(0.25f32.to_bits()) << 64, 0] {
            gif.write(1, qword, &mut gs);
        }
        assert_eq!(q(&gs), 0.25f32.to_bits());
        for qword in [tag(0x1, 1), 0] {
            gif.write(1, qword, &mut gs);
        }
        assert_eq!(q(&gs), 1f32.to_bits());
    }

    /// A REGLIST tag's PRIM field is ignored, PRE or not: PRIM stays as a
    /// register list set it.
    #[test]
    fn reglist_tags_leave_prim() {
        let mut gs = Gs::default();
        let mut gif = Gif::default();
        // REGLIST, NLOOP 1, 2 registers: PRIM (sprite), RGBAQ.
        gif.write(2, 1 | (1u128 << 58) | (2u128 << 60) | (0x10u128 << 64), &mut gs);
        gif.write(2, 6, &mut gs);
        assert_eq!(gs.regs[usize::from(reg::PRIM)], 6);
        // REGLIST with PRE and a PRIM field of 0 (a point): ignored.
        gif.write(
            2,
            1 | (1 << 15) | (1 << 46) | (1u128 << 58) | (2u128 << 60) | (0x55u128 << 64),
            &mut gs,
        );
        assert_eq!(gs.regs[usize::from(reg::PRIM)], 6);
    }
}
