//! The OBC1, of Metal Combat: reaches the list of sprites it keeps in the
//! cartridge's RAM a sprite at a time.

use serde::{Deserialize, Serialize};

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Obc1 {
    /// The list of the two: 0 or 1.
    second: bool,
    /// The sprite.
    k: u8,
}

impl Obc1 {
    fn place(&self, at: u16) -> usize {
        let base = if self.second { 0x1800 } else { 0x1C00 };
        match at & 7 {
            n @ 0..=3 => base + 4 * usize::from(self.k) + usize::from(n),
            _ => base + 0x200 + usize::from(self.k >> 2),
        }
    }

    pub fn read(&self, at: u16, ram: &[u8]) -> u8 {
        let at = at & 0x1FFF;
        let place = if matches!(at, 0x1FF0..=0x1FF4) {
            self.place(at)
        } else {
            usize::from(at)
        };
        ram.get(place).copied().unwrap_or(0)
    }

    pub fn write(&mut self, at: u16, v: u8, ram: &mut [u8]) {
        let at = at & 0x1FFF;
        let (place, mask, v) = match at {
            0x1FF0..=0x1FF3 => (self.place(at), 0xFF, v),
            0x1FF4 => {
                let shift = 2 * (self.k & 3);
                (self.place(at), 3 << shift, v << shift)
            }
            _ => (usize::from(at), 0xFF, v),
        };
        match at {
            0x1FF5 => self.second = v & 1 != 0,
            0x1FF6 => self.k = v & 0x7F,
            _ => {}
        }
        if let Some(to) = ram.get_mut(place) {
            *to = *to & !mask | v & mask;
        }
    }

    /// The registers, from the RAM under them.
    pub fn settle(&mut self, ram: &[u8]) {
        self.second = ram.get(0x1FF5).is_some_and(|v| v & 1 != 0);
        self.k = ram.get(0x1FF6).map_or(0, |v| v & 0x7F);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reaches_a_sprites_bits() {
        let mut ram = vec![0; 0x2000];
        let mut c = Obc1::default();
        for (at, v) in [(0x7FF5, 1), (0x7FF6, 6), (0x7FF1, 99), (0x7FF4, 3)] {
            c.write(at, v, &mut ram);
        }
        assert_eq!((ram[0x1800 + 25], ram[0x1A01]), (99, 0x30));
        assert_eq!(c.read(0x7FF1, &ram), 99);
    }
}
