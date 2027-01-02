//! The console's memory. Its 32-bit words are kept as the host's (least
//! significant byte first), which is what most accesses want: bytes and
//! halfwords are found by turning their address around.

pub struct Ram {
    pub bytes: Box<[u8]>,
}

impl Ram {
    pub fn new(size: usize) -> Self {
        Self {
            bytes: vec![0; size].into(),
        }
    }

    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// (Past the end: nothing is there, zeros are read.)
    #[inline(always)]
    pub fn read32(&self, at: usize) -> u32 {
        match self.bytes.get(at..at + 4) {
            Some(b) => u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            None => 0,
        }
    }

    #[inline(always)]
    pub fn write32(&mut self, at: usize, v: u32) {
        if let Some(b) = self.bytes.get_mut(at..at + 4) {
            b.copy_from_slice(&v.to_le_bytes());
        }
    }

    #[inline(always)]
    pub fn read8(&self, at: usize) -> u8 {
        self.bytes.get(at ^ 3).copied().unwrap_or(0)
    }

    #[inline(always)]
    pub fn write8(&mut self, at: usize, v: u8) {
        if let Some(b) = self.bytes.get_mut(at ^ 3) {
            *b = v;
        }
    }

    #[inline(always)]
    pub fn read16(&self, at: usize) -> u16 {
        match self.bytes.get(at ^ 2..(at ^ 2) + 2) {
            Some(b) => u16::from_le_bytes([b[0], b[1]]),
            None => 0,
        }
    }

    #[inline(always)]
    pub fn write16(&mut self, at: usize, v: u16) {
        if let Some(b) = self.bytes.get_mut(at ^ 2..(at ^ 2) + 2) {
            b.copy_from_slice(&v.to_le_bytes());
        }
    }

    #[inline(always)]
    pub fn read64(&self, at: usize) -> u64 {
        u64::from(self.read32(at)) << 32 | u64::from(self.read32(at + 4))
    }

    #[inline(always)]
    pub fn write64(&mut self, at: usize, v: u64) {
        self.write32(at, (v >> 32) as u32);
        self.write32(at + 4, v as u32);
    }

    /// `N` bytes, aligned.
    #[inline(always)]
    pub fn read<const N: usize>(&self, at: usize) -> u64 {
        match N {
            1 => self.read8(at).into(),
            2 => self.read16(at).into(),
            4 => self.read32(at).into(),
            _ => self.read64(at),
        }
    }

    #[inline(always)]
    pub fn write<const N: usize>(&mut self, at: usize, v: u64) {
        match N {
            1 => self.write8(at, v as u8),
            2 => self.write16(at, v as u16),
            4 => self.write32(at, v as u32),
            _ => self.write64(at, v),
        }
    }
}
