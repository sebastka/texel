//! The Game Boy Printer, on the link cable: it takes pictures in packets,
//! and prints them on a strip of paper.

use serde::{Deserialize, Serialize};

const WIDTH: usize = crate::WIDTH;
/// A packet with no byte for so many frames is given up (0.1 s).
const PATIENCE: u8 = 7;
/// Paper kept at most, in lines: a few metres.
const LONGEST: usize = 20_000;

/// A strip torn off: shades, from 0 (white) to 3, 160 to a line.
pub type Print = Vec<u8>;

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Printer {
    /// A packet's bytes so far.
    packet: Vec<u8>,
    /// Frames since its last one.
    idle: u8,
    memory: Vec<u8>,
    status: u8,
    /// Statuses told before the printing is over.
    printing: u8,
    paper: Vec<u8>,
    torn: Vec<Print>,
}

impl Printer {
    /// A byte comes: its answer, given at the same time.
    pub fn exchange(&mut self, v: u8) -> u8 {
        self.idle = 0;
        let n = self.packet.len();
        match n {
            0 if v != 0x88 => return 0,
            1 if v != 0x33 => {
                self.packet.clear();
                return 0;
            }
            _ => self.packet.push(v),
        }
        // The head, the data, its sum, and two answers.
        let Some(length) = self
            .packet
            .get(4..6)
            .map(|l| usize::from(l[0]) | usize::from(l[1]) << 8)
        else {
            return 0;
        };
        if n == 8 + length {
            return 0x81;
        }
        if n < 9 + length {
            return 0;
        }
        let packet = std::mem::take(&mut self.packet);
        let before = self.status;
        self.run(&packet, length);
        if packet[2] == 0x0F {
            self.status
        } else {
            before | self.status & 1
        }
    }

    fn run(&mut self, packet: &[u8], length: usize) {
        let (head, rest) = packet[2..].split_at(4 + length);
        let sum = head.iter().fold(0_u16, |s, b| s.wrapping_add((*b).into()));
        if sum != u16::from_le_bytes([rest[0], rest[1]]) {
            self.status |= 1;
            return;
        }
        self.status &= !1;
        let data = &head[4..];
        match head[0] {
            1 => {
                self.memory.clear();
                self.status = 0;
                self.printing = 0;
            }
            2 if data.len() >= 4 => self.print(data),
            4 if !data.is_empty() => {
                if head[1] == 0 {
                    self.memory.extend(data);
                } else {
                    self.expand(data);
                }
                self.memory.truncate(0x2000);
                self.status |= 8;
            }
            0x0F if self.printing > 0 => {
                self.printing -= 1;
                self.status = if self.printing > 0 { 6 } else { 4 };
            }
            _ => {}
        }
    }

    /// Runs of bytes: the same one, or others.
    fn expand(&mut self, data: &[u8]) {
        let mut at = 0;
        while let Some(&n) = data.get(at) {
            at += 1;
            if n & 0x80 != 0 {
                let Some(&b) = data.get(at) else { return };
                self.memory.extend(std::iter::repeat_n(b, usize::from(n & 0x7F) + 2));
                at += 1;
            } else {
                let to = (at + usize::from(n) + 1).min(data.len());
                self.memory.extend(&data[at..to]);
                at = to;
            }
        }
    }

    fn print(&mut self, data: &[u8]) {
        let palette = if data[2] == 0 { 0xE4 } else { data[2] };
        let (before, after) = (usize::from(data[1] >> 4), usize::from(data[1] & 15));
        // (Blank paper before: only within a strip.)
        if before > 0 && !self.paper.is_empty() {
            self.tear();
        }
        // Rows of 20 tiles.
        for row in self.memory.as_chunks::<{ WIDTH / 8 * 16 }>().0 {
            for line in 0..8 {
                for x in 0..WIDTH {
                    let tile = &row[x / 8 * 16 + 2 * line..][..2];
                    let bit = 7 - (x & 7);
                    let colour = tile[0] >> bit & 1 | (tile[1] >> bit & 1) << 1;
                    self.paper.push(palette >> (2 * colour) & 3);
                }
            }
        }
        self.memory.clear();
        if after > 0 || self.paper.len() >= LONGEST * WIDTH {
            self.tear();
        }
        (self.status, self.printing) = (6, 3);
    }

    fn tear(&mut self) {
        let paper = std::mem::take(&mut self.paper);
        if !paper.is_empty() {
            self.torn.push(paper);
        }
    }

    /// A frame went by.
    pub fn wait(&mut self) {
        self.idle = self.idle.saturating_add(1);
        if self.idle >= PATIENCE {
            self.packet.clear();
        }
    }

    pub fn take(&mut self) -> Option<Print> {
        (!self.torn.is_empty()).then(|| self.torn.remove(0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(p: &mut Printer, command: u8, packed: bool, data: &[u8]) -> (u8, u8) {
        let mut body = vec![command, packed.into()];
        body.extend((data.len() as u16).to_le_bytes());
        body.extend(data);
        let sum = body.iter().fold(0_u16, |s, b| s.wrapping_add((*b).into()));
        for b in [0x88, 0x33].into_iter().chain(body).chain(sum.to_le_bytes()) {
            assert_eq!(p.exchange(b), 0);
        }
        (p.exchange(0), p.exchange(0))
    }

    #[test]
    fn prints() {
        let mut p = Printer::default();
        assert_eq!(packet(&mut p, 1, false, &[]), (0x81, 0));
        // Two rows, of the darkest shade: as they are, and packed.
        assert_eq!(packet(&mut p, 4, false, &[0xFF; 320]), (0x81, 0));
        assert_eq!(
            packet(&mut p, 4, true, &[0xFF, 0xFF, 0xFF, 0xFF, 0xBC, 0xFF]),
            (0x81, 8)
        );
        assert_eq!(p.memory.len(), 640);
        assert_eq!(packet(&mut p, 4, false, &[]), (0x81, 8));
        assert_eq!(packet(&mut p, 2, false, &[1, 0x13, 0xE4, 0x40]), (0x81, 8));
        assert_eq!(packet(&mut p, 0xF, false, &[]), (0x81, 6));
        assert_eq!(packet(&mut p, 0xF, false, &[]), (0x81, 6));
        assert_eq!(packet(&mut p, 0xF, false, &[]), (0x81, 4));
        assert_eq!(p.take(), Some(vec![3; 160 * 16]));
        assert_eq!(p.take(), None);
    }
}
