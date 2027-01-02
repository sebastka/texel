//! The last minute of play, to go back in.

use std::collections::VecDeque;

/// A minute.
const MOST: usize = 600;
/// Memory they may take (a game's state is 30 to 230 KB; a Nintendo 64's 4 to
/// 9 MB, most of it the same as in the one before).
const MOST_BYTES: usize = 48 << 20;
/// States are compared by pieces of this.
const PIECE: usize = 1024;

/// What it takes to go back to a state from the one after it: its length, and
/// its pieces that differ.
struct Step {
    len: usize,
    pieces: Vec<(u32, Box<[u8]>)>,
}

impl Step {
    fn between(old: &[u8], new: &[u8]) -> Self {
        let differ = |(k, piece): &(usize, &[u8])| new.get(k * PIECE..k * PIECE + piece.len()) != Some(*piece);
        let pieces = old.chunks(PIECE).enumerate().filter(differ);
        Self {
            len: old.len(),
            pieces: pieces.map(|(k, piece)| (k as u32, piece.into())).collect(),
        }
    }

    fn bytes(&self) -> usize {
        self.pieces.iter().map(|(_, piece)| piece.len()).sum()
    }

    fn undo(self, state: &mut Vec<u8>) {
        state.resize(self.len, 0);
        for (k, piece) in self.pieces {
            let at = k as usize * PIECE;
            state[at..at + piece.len()].copy_from_slice(&piece);
        }
    }
}

#[derive(Default)]
pub struct Past {
    /// The last state, whole, and how to go back from each to the one before.
    last: Option<Vec<u8>>,
    steps: VecDeque<Step>,
    bytes: usize,
    frames: u32,
}

impl Past {
    /// Before each frame. True: a state is due (`keep`). `every`: frames between two states.
    pub fn frame(&mut self, every: u32) -> bool {
        let due = self.frames == 0;
        self.frames = (self.frames + 1) % every;
        due
    }

    pub fn keep(&mut self, state: Vec<u8>) {
        if let Some(last) = self.last.take() {
            let step = Step::between(&last, &state);
            self.bytes += step.bytes();
            self.steps.push_back(step);
        }
        self.last = Some(state);
        while self.steps.len() >= MOST || self.bytes > MOST_BYTES {
            self.bytes -= self.steps.pop_front().map_or(0, |s| s.bytes());
        }
    }

    /// The last one, gone from here.
    pub fn back(&mut self) -> Option<Vec<u8>> {
        let state = self.last.take()?;
        if let Some(step) = self.steps.pop_back() {
            self.bytes -= step.bytes();
            let mut before = state.clone();
            step.undo(&mut before);
            self.last = Some(before);
        }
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
            if past.frame(6) {
                past.keep(n.to_le_bytes().to_vec());
            }
        }
        assert_eq!((past.steps.len(), past.bytes), (MOST - 1, 4 * (MOST - 1)));
        assert_eq!(past.back(), Some(4998_u32.to_le_bytes().to_vec()));
        assert_eq!(past.back(), Some(4992_u32.to_le_bytes().to_vec()));
        while past.back().is_some() {}
        assert_eq!(past.bytes, 0);
        for n in 0..200 {
            past.keep(vec![n; 1 << 20]);
        }
        assert_eq!(past.steps.len(), MOST_BYTES >> 20);
        // Longer or shorter than the one before, and only what differs kept.
        let states = [
            vec![1; 5000],
            vec![1; 3000],
            [vec![1; 3000], vec![2; 9]].concat(),
            vec![3; 10],
        ];
        let mut past = Past::default();
        states.iter().for_each(|s| past.keep(s.clone()));
        assert!(past.bytes < 8000, "{}", past.bytes);
        for s in states.iter().rev() {
            assert_eq!(past.back().as_ref(), Some(s));
        }
        assert_eq!((past.back(), past.bytes), (None, 0));
    }
}
