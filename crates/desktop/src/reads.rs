//! What a game will likely read next of a disc of the server's, from
//! earlier plays by anyone, and what it does read, for the plays to come.
//! The website's counts and rules (`disc-reader.ts`): both teach the server
//! and learn from it.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

/// A block: its file's index above `FILE_SHIFT`, its number in it below (as
/// the server's `reads.rs` has it).
pub(crate) type Block = u32;
const FILE_SHIFT: u32 = 20;
/// What the first block read comes after.
pub(crate) const START: Block = u32::MAX;
/// Blocks had ahead by what came next before, at most, and how likely (from
/// here) each must be.
const LEARNT_AHEAD: usize = 12;
const LIKELY: f64 = 0.1;
/// Blocks read on in order: at most, and where the next ones are known.
const READ_AHEAD: u32 = 8;
const READ_AHEAD_KNOWN: u32 = 2;
/// Pairs told at once, at most: the server takes no more.
const TELL_PAIRS: usize = 2000;
/// Pairs kept while the server does not answer.
const KEPT_PAIRS: usize = 10 * TELL_PAIRS;

pub(crate) fn block(file: usize, n: u64) -> Block {
    ((file as u32) << FILE_SHIFT) | n as u32
}

pub(crate) fn place(b: Block) -> (usize, u64) {
    ((b >> FILE_SHIFT) as usize, u64::from(b & ((1 << FILE_SHIFT) - 1)))
}

/// What the server knows of a disc.
#[derive(Default, Deserialize)]
pub(crate) struct Learnt {
    /// Of the disc's files: what is told is of these.
    version: String,
    /// Triples: a block, one that came after it, how many times.
    next: Vec<u32>,
}

/// What the game read, for the server.
#[derive(Debug, PartialEq, Serialize)]
pub(crate) struct Told {
    version: String,
    /// Pairs: a block, the one read after it.
    pairs: Vec<Block>,
}

pub(crate) struct Reads {
    version: String,
    /// Blocks that came after one, and how likely.
    next: HashMap<Block, Vec<(Block, f64)>>,
    pairs: Vec<[Block; 2]>,
    /// The last block read; None when what comes next follows from nothing.
    last: Option<Block>,
    in_a_row: u32,
}

impl Reads {
    /// `learnt`: None from a server that does not learn, which is told
    /// nothing.
    pub fn new(learnt: Option<Learnt>) -> Self {
        let Learnt { version, next: rows } = learnt.unwrap_or_default();
        let mut next: HashMap<Block, Vec<(Block, f64)>> = HashMap::new();
        for &[from, to, times] in rows.as_chunks::<3>().0 {
            next.entry(from).or_default().push((to, f64::from(times)));
        }
        for after in next.values_mut() {
            let all: f64 = after.iter().map(|a| a.1).sum();
            after.iter_mut().for_each(|a| a.1 /= all.max(1.0));
        }
        Self {
            version,
            next,
            pairs: Vec::new(),
            last: Some(START),
            in_a_row: 0,
        }
    }

    /// The game goes on from elsewhere: from the start, or a loaded state.
    pub fn jumped(&mut self, from_start: bool) {
        self.last = from_start.then_some(START);
        self.in_a_row = 0;
    }

    /// The game reads `b`.
    pub fn read(&mut self, b: Block) {
        match self.last {
            // (`START` has no next.)
            Some(l) if l.checked_add(1) == Some(b) => self.in_a_row += 1,
            Some(l) if l == b => return,
            _ => self.in_a_row = 0,
        }
        if let Some(l) = self.last
            && !self.version.is_empty()
            && self.pairs.len() < KEPT_PAIRS
        {
            self.pairs.push([l, b]);
        }
        self.last = Some(b);
    }

    /// The blocks likely to come after the last one, the likeliest first.
    pub fn plan(&self) -> Vec<Block> {
        let Some(b) = self.last else {
            return Vec::new();
        };
        let mut plan = Vec::new();
        let mut seen = HashSet::from([b]);
        // Following each on.
        let mut open = vec![(b, 1.0)];
        while plan.len() < LEARNT_AHEAD
            && let Some(best) = (0..open.len()).reduce(|a, i| if open[i].1 > open[a].1 { i } else { a })
        {
            let (from, likely) = open.remove(best);
            if from != b {
                plan.push(from);
            }
            for &(to, share) in self.next.get(&from).into_iter().flatten() {
                if likely * share >= LIKELY && seen.insert(to) {
                    open.push((to, likely * share));
                }
            }
        }
        if b != START {
            // Further the longer it reads on; little after a jump, which the
            // next one may follow at once.
            let known = self.next.contains_key(&b);
            let most = if known { READ_AHEAD_KNOWN } else { READ_AHEAD };
            let on = most.min(2 << self.in_a_row.min(8));
            // (Not into the next file, whose blocks have other numbers.)
            let left = (1 << FILE_SHIFT) - 1 - place(b).1 as u32;
            plan.extend((1..=on.min(left)).map(|i| b + i).filter(|n| !seen.contains(n)));
        }
        plan
    }

    /// What to tell the server, since last told.
    pub fn tell(&mut self) -> Option<Told> {
        if self.pairs.is_empty() {
            return None;
        }
        let n = self.pairs.len().min(TELL_PAIRS);
        Some(Told {
            version: self.version.clone(),
            pairs: self.pairs.drain(..n).flatten().collect(),
        })
    }

    /// The server wants none of it: another version of the disc by now.
    pub fn stop_telling(&mut self) {
        self.version.clear();
        self.pairs.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn learnt(next: &[[u32; 3]]) -> Option<Learnt> {
        Some(Learnt {
            version: "v".into(),
            next: next.concat(),
        })
    }

    #[test]
    fn what_came_next_before_is_had_ahead() {
        // From the start: 10, then mostly 50, at times 90, once 99.
        let next = [
            [START, 10, 4],
            [10, 50, 12],
            [10, 90, 7],
            [10, 99, 1],
            [50, 51, 3],
            [51, 10, 3],
        ];
        let mut r = Reads::new(learnt(&next));
        assert_eq!(r.plan(), [10, 50, 51, 90]);
        r.read(10);
        // Then a little in order.
        assert_eq!(r.plan(), [50, 51, 90, 11, 12]);
        // Nothing is known after 90: in order, further as it goes on.
        r.read(90);
        assert_eq!(r.plan(), [91, 92]);
        r.read(91);
        assert_eq!(r.plan(), [92, 93, 94, 95]);
        r.read(92);
        assert_eq!(r.plan().len(), 8);
        // A loaded state: nothing leads there.
        r.jumped(false);
        assert!(r.plan().is_empty());
        r.read(7);
        r.jumped(true);
        assert_eq!(r.plan()[0], 10);
        r.read(block(1, 3));
        let told = r.tell().unwrap();
        let pairs = [START, 10, 10, 90, 90, 91, 91, 92, START, block(1, 3)];
        assert_eq!((told.version.as_str(), &told.pairs[..]), ("v", &pairs[..]));
        assert_eq!(r.tell(), None);
        assert_eq!(place(block(1, 3)), (1, 3));
    }

    #[test]
    fn little_is_told_at_once_and_nothing_to_who_does_not_ask() {
        let mut r = Reads::new(learnt(&[]));
        for i in 0..3000 {
            r.read(i * 2);
        }
        assert_eq!(r.tell().unwrap().pairs.len(), 2 * TELL_PAIRS);
        assert_eq!(r.tell().unwrap().pairs.len(), 2 * 1000);
        r.read(1);
        r.stop_telling();
        r.read(3);
        assert_eq!(r.tell(), None);
        let mut r = Reads::new(None);
        r.read(1);
        assert_eq!(r.tell(), None);
        assert_eq!(r.plan(), [2, 3]);
    }
}
