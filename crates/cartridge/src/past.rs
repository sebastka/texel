//! The last minute of play, to go back in.

use std::collections::VecDeque;

/// Frames between two states.
const EVERY: u32 = 6;
/// A minute.
const MOST: usize = 600;
/// Memory they may take (a game's state is 30 to 230 KB).
const MOST_BYTES: usize = 48 << 20;

#[derive(Default)]
pub struct Past {
    states: VecDeque<Vec<u8>>,
    bytes: usize,
    frames: u32,
}

impl Past {
    /// Before each frame. True: a state is due (`keep`).
    pub fn frame(&mut self) -> bool {
        let due = self.frames == 0;
        self.frames = (self.frames + 1) % EVERY;
        due
    }

    pub fn keep(&mut self, state: Vec<u8>) {
        self.bytes += state.len();
        self.states.push_back(state);
        while self.states.len() > MOST || self.bytes > MOST_BYTES {
            self.bytes -= self.states.pop_front().map_or(0, |s| s.len());
        }
    }

    /// The last one, gone from here.
    pub fn back(&mut self) -> Option<Vec<u8>> {
        let state = self.states.pop_back()?;
        self.bytes -= state.len();
        self.frames = 0;
        Some(state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_minute_and_no_more() {
        let mut past = Past::default();
        for n in 0..5000_u32 {
            if past.frame() {
                past.keep(n.to_le_bytes().to_vec());
            }
        }
        assert_eq!((past.states.len(), past.bytes), (MOST, 4 * MOST));
        assert_eq!(past.back(), Some(4998_u32.to_le_bytes().to_vec()));
        assert_eq!(past.back(), Some(4992_u32.to_le_bytes().to_vec()));
        while past.back().is_some() {}
        assert_eq!(past.bytes, 0);
        for _ in 0..200 {
            past.keep(vec![0; 1 << 20]);
        }
        assert_eq!(past.states.len(), MOST_BYTES >> 20);
    }
}
