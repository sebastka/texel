//! The Graphics Synthesizer's privileged registers, mapped at 0x12000000:
//! display setup (PMODE, SMODE, DISPFB, DISPLAY, BGCOLOR...) and CSR, its
//! status and control.

/// CSR: revision and ID in the upper half.
const CSR_ID: u64 = 0x551B_0000;
/// CSR: the FIFO is empty.
const CSR_FIFO_EMPTY: u64 = 1 << 14;
/// CSR events, set by the GS and cleared by writing 1.
pub const CSR_VSINT: u64 = 1 << 3;
const CSR_EVENTS: u64 = 0x1F;
pub const CSR_SIGNAL: u64 = 1 << 0;
pub const CSR_FINISH: u64 = 1 << 1;
const CSR_RESET: u64 = 1 << 9;
const CSR_FIELD: u64 = 1 << 13;

/// `Shown::alpha`: each pixel's own (doubled, as 0x80 is 1.0).
pub const ALPHA_OF_PIXEL: u32 = 0x100;

/// The picture the merge circuit makes, of one read circuit: the first over
/// BGCOLOR, by PMODE's ALP or its own alpha, or the second. Games fade the
/// screen so, or hide what they draw while a level loads (Jak and Daxter:
/// ALP 0). With both circuits on and blended, the second alone: they show the
/// same buffer a line apart, to soften an interlaced picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shown {
    pub dispfb: u64,
    pub display: u64,
    /// 0 to 0xFF, or `ALPHA_OF_PIXEL`.
    pub alpha: u32,
    /// RGB, red lowest.
    pub background: u32,
}

impl Shown {
    /// A pixel (RGBA, alpha highest) over the background.
    pub fn blend(&self, rgba: u32) -> u32 {
        let alpha = match self.alpha {
            ALPHA_OF_PIXEL => ((rgba >> 24) * 2).min(0xFF),
            alpha => alpha,
        };
        [0, 8, 16].into_iter().fold(0, |out, at| {
            let [s, d] = [rgba, self.background].map(|c| c >> at & 0xFF);
            out | (((s * alpha + d * (0xFF - alpha)) / 0xFF) << at)
        })
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Privileged {
    /// The registers at 0x12000000-0x120000F0, by index (offset / 16).
    pub regs: [u64; 16],
    pub csr: u64,
    pub imr: u64,
    pub siglblid: u64,
    /// Register writes, for diagnostics: (offset, value).
    pub writes: Vec<(u32, u64)>,
}

impl Default for Privileged {
    fn default() -> Self {
        Self {
            regs: [0; 16],
            csr: 0,
            imr: 0x7F00,
            siglblid: 0,
            writes: Vec::new(),
        }
    }
}

/// Names of the registers at 0x12000000 + 16 * index.
pub const REG_NAMES: [&str; 16] = [
    "PMODE", "SMODE1", "SMODE2", "SRFSH", "SYNCH1", "SYNCH2", "SYNCV", "DISPFB1", "DISPLAY1", "DISPFB2", "DISPLAY2",
    "EXTBUF", "EXTDATA", "EXTWRITE", "BGCOLOR", "?",
];

impl Privileged {
    /// Whether the CRTC is set for PAL: SYNCV's parts (front porch, back
    /// porch, sync, display, in half-lines) make 625 half-lines a field
    /// for PAL, 525 for NTSC.
    pub fn pal(&self) -> bool {
        (600..=650).contains(&self.half_lines())
    }

    fn half_lines(&self) -> u64 {
        let v = self.regs[6];
        let part = |lo: u32, bits: u32| (v >> lo) & ((1 << bits) - 1);
        part(0, 10) + part(10, 10) + part(20, 12) + part(32, 10) + part(42, 11) + part(53, 11)
    }

    /// The lines a read circuit can show: DISPLAY's height (DH, in
    /// lines of the frame) capped at the video mode's, 576 for PAL, 480
    /// for NTSC (half that a field, or not interlaced), then divided by
    /// MAGV. Field mode reads one buffer line per two shown. Other modes
    /// (SYNCV giving neither) are not capped. As PCSX2, which limits the
    /// height to the video mode's: games set DH to 1023 for their movies
    /// (Midnight Club, Donald Duck), which read past the picture.
    pub fn display_height(&self, display: u64) -> u32 {
        let dh = ((display >> 44) & 0x7FF) as u32 + 1;
        let magv = ((display >> 27) & 3) as u32 + 1;
        let smode2 = self.regs[2];
        let interlaced = smode2 & 1 != 0;
        let frame = match self.half_lines() {
            600..=650 => Some(576),
            500..=550 => Some(480),
            _ => None,
        };
        let cap = frame.map_or(u32::MAX, |f| if interlaced { f } else { f / 2 });
        let mut h = (dh.min(cap) / magv).clamp(1, 1024);
        if interlaced && smode2 & 2 != 0 {
            h = (h / 2).max(1);
        }
        h
    }

    /// What the display shows; `None` when it is off.
    pub fn shown(&self) -> Option<Shown> {
        let pmode = self.regs[0];
        let [first, second, by_alp, over_background] = [0, 1, 5, 7].map(|bit| pmode >> bit & 1 != 0);
        let alpha = if by_alp {
            (pmode >> 8) as u32 & 0xFF
        } else {
            ALPHA_OF_PIXEL
        };
        let shown = |circuit: usize, alpha| Shown {
            dispfb: self.regs[7 + 2 * circuit],
            display: self.regs[8 + 2 * circuit],
            alpha,
            background: self.regs[14] as u32 & 0xFF_FFFF,
        };
        match (first, second) {
            (false, false) => None,
            (true, false) => Some(shown(0, alpha)),
            (true, true) if over_background => Some(shown(0, alpha)),
            _ => Some(shown(1, 0xFF)),
        }
    }

    /// Starts a vertical blank: the VSINT event, and the next field.
    pub fn vblank(&mut self) {
        self.csr |= CSR_VSINT;
        self.csr ^= CSR_FIELD;
    }

    fn csr_value(&self) -> u64 {
        CSR_ID | CSR_FIFO_EMPTY | (self.csr & (CSR_EVENTS | CSR_FIELD))
    }

    /// `offset`: from 0x12000000.
    pub fn read64(&self, offset: u32) -> u64 {
        match offset {
            0x0000..=0x00FF => self.regs[(offset >> 4) as usize & 15],
            0x1000 => self.csr_value(),
            0x1010 => self.imr,
            0x1080 => self.siglblid,
            _ => 0,
        }
    }

    pub fn write64(&mut self, offset: u32, value: u64) {
        if self.writes.len() < 4096 {
            self.writes.push((offset, value));
        }
        match offset {
            0x0000..=0x00FF => self.regs[(offset >> 4) as usize & 15] = value,
            0x1000 => {
                self.csr &= !(value & CSR_EVENTS);
                if value & CSR_RESET != 0 {
                    self.csr &= CSR_FIELD;
                }
            }
            0x1010 => self.imr = value,
            0x1080 => self.siglblid = value,
            _ => {}
        }
    }

    /// Whether IMR, `old` before a write, now lets through an event CSR
    /// already holds: unmasking it raises its interrupt then (an event
    /// that came while masked is not lost; PCSX2's `IMRwrite`).
    pub fn unmasked_pending(&self, old: u64) -> bool {
        let unmasked = (old & !self.imr) >> 8;
        self.csr & unmasked & CSR_EVENTS != 0
    }

    /// 32-bit accesses reach either half of a 64-bit register.
    pub fn read32(&self, offset: u32) -> u32 {
        (self.read64(offset & !7) >> ((offset & 4) * 8)) as u32
    }

    pub fn write32(&mut self, offset: u32, value: u32) {
        let base = offset & !7;
        let shift = (offset & 4) * 8;
        let old = match base {
            // CSR: writing one half must not act on the other's bits.
            0x1000 => 0,
            _ => self.read64(base),
        };
        let merged = (old & !(0xFFFF_FFFF << shift)) | (u64::from(value) << shift);
        self.write64(base, merged);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csr_events() {
        let mut gs = Privileged::default();
        assert_eq!(gs.read32(0x1000) >> 16, 0x551B);
        gs.vblank();
        assert_ne!(gs.read64(0x1000) & CSR_VSINT, 0);
        gs.write64(0x1000, CSR_VSINT);
        assert_eq!(gs.read64(0x1000) & CSR_VSINT, 0);
        gs.write32(0x0E4, 0x1234);
        assert_eq!(gs.read64(0x0E0), 0x1234_0000_0000);
        // A SIGNAL while masked: its interrupt comes once unmasked.
        gs.write64(0x1010, 0xFF00);
        gs.csr |= CSR_SIGNAL;
        let old = gs.imr;
        gs.write64(0x1010, 0xFF00);
        assert!(!gs.unmasked_pending(old));
        gs.write64(0x1010, 0xFE00);
        assert!(gs.unmasked_pending(old));
        let old = gs.imr;
        gs.write64(0x1010, 0xFE00);
        assert!(!gs.unmasked_pending(old));
    }

    /// DISPLAY's height capped at the video mode's lines: a PAL field-mode
    /// movie with DH 1023 shows 288 lines (Donald Duck), not 512; NTSC
    /// frame mode keeps its 448; a mode neither PAL nor NTSC is not capped.
    #[test]
    fn the_display_height_is_the_video_modes_at_most() {
        let display = |dh: u64, magv: u64| dh << 44 | magv << 27;
        let mut gs = Privileged::default();
        // SYNCV: PAL's parts, then NTSC's (as the BIOS sets them).
        let (pal, ntsc) = (0x00A9_0005_0210_1401_u64, 0x00C7_8006_01A0_1801_u64);
        gs.regs[6] = pal;
        assert!(gs.pal());
        gs.regs[2] = 3;
        assert_eq!(gs.display_height(display(1023, 0)), 288);
        gs.regs[2] = 1;
        assert_eq!(gs.display_height(display(1023, 0)), 576);
        assert_eq!(gs.display_height(display(511, 0)), 512);
        gs.regs[2] = 0;
        assert_eq!(gs.display_height(display(1023, 1)), 144);
        gs.regs[6] = ntsc;
        assert!(!gs.pal());
        gs.regs[2] = 1;
        assert_eq!(gs.display_height(display(447, 0)), 448);
        assert_eq!(gs.display_height(display(1023, 0)), 480);
        gs.regs[6] = 0;
        assert_eq!(gs.display_height(display(1023, 0)), 1024);
    }
}

#[cfg(test)]
mod shown_tests {
    use super::*;

    fn shown(pmode: u64) -> Option<Shown> {
        let mut p = Privileged::default();
        p.regs[0] = pmode;
        p.regs[7] = 1;
        p.regs[9] = 2;
        p.regs[14] = 0x20_40_60;
        p.shown()
    }

    /// PMODE's merge (the GS User's Manual, 5.2.3).
    #[test]
    fn the_first_circuit_is_blended_with_the_background() {
        assert_eq!(shown(0x21), shown(0x21 | 1 << 7));
        assert_eq!(shown(0xFF00), None);
        let pixel = 0x40FF_8000;
        for (pmode, dispfb, want) in [
            // ALP: none of the picture, all of it, a fifth.
            (0x0021, 1, 0x20_4060),
            (0xFF21, 1, 0xFF_8000),
            (0x3321, 1, 0x4C_4C4C),
            // Its own alpha: 0x40 is a half.
            (0x0001, 1, 0x8F_602F),
            // Both circuits: the first over the background, or the second.
            (0x00A3, 1, 0x20_4060),
            (0x8023, 2, 0xFF_8000),
            (0x0002, 2, 0xFF_8000),
        ] {
            let s = shown(pmode).unwrap();
            assert_eq!((s.dispfb, s.blend(pixel)), (dispfb, want), "PMODE {pmode:#x}");
        }
    }
}
