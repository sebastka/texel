//! The wireless adapter, plugged into the port in place of the cable: it is
//! told what to do by words of 32 bits, and carries packets between one
//! console that serves and up to four that join it. Here it hears the
//! adapters of the consoles of the same `Link`, at once and without loss.

use serde::{Deserialize, Serialize};

use crate::System;

/// A word of no meaning, while the other side speaks.
const IDLE: u32 = 0x8000_0000;
const COMMAND: u32 = 0x9966_0000;
/// What its maker's name is spelt with at first, and the end.
const NAME: [u16; 5] = [0x494E, 0x544E, 0x4E45, 0x4F44, 0x8001];
/// Of a packet, in bytes: from the one that serves, and from the others.
const MOST_SERVED: usize = 87;
const MOST_JOINED: usize = 16;
/// Until the adapter's clock starts, in cycles: games want 40 µs.
pub const PAUSE: u64 = 1200;
/// Its hardware and firmware.
const VERSION: u32 = 0x0083_0117;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
enum Talk {
    /// Spells the name, this far.
    #[default]
    Name,
    /// Waits for a command, or for so many more words of it.
    Command { left: u8 },
    /// Answers, from the word `at` on.
    Answer { at: u8 },
    /// Has the clock: tells the console once something happens.
    Waits,
    /// Tells it, from the word `at` on.
    Tells { at: u8 },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
enum Role {
    #[default]
    Idle,
    Serves {
        open: bool,
    },
    Searches,
    /// Asked to join this one; what came of it: its place there.
    Joins {
        host: u16,
        place: Option<u8>,
    },
    Joined {
        host: u16,
        place: u8,
    },
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Adapter {
    talk: Talk,
    /// Where it is in `NAME`, and what the console sent last.
    letter: u8,
    heard: u16,
    /// A command as it comes, or what is told: its first word, and the rest.
    words: Vec<u32>,
    /// The command is whole: for `serve`.
    asked: bool,
    role: Role,
    /// Its name among the adapters, a new one each time it serves or joins.
    id: u16,
    /// What the console says of itself to those who search.
    about: [u32; 6],
    setup: u32,
    /// Serving: who joined, by place.
    places: [Option<u16>; 4],
    /// What came and was not fetched yet: from the one that serves, or from
    /// each that joined.
    came: [Vec<u8>; 4],
    /// Joined: goes with the next packet of the one that serves.
    goes: Option<Vec<u8>>,
    /// Serving: what was sent last.
    sent: Vec<u8>,
    /// Frames it has waited.
    waited: u32,
    /// The clock will be its own once this is answered.
    then_waits: bool,
    /// What there is to tell, once the console waits for it.
    news: Option<(u8, Option<u32>)>,
}

impl Adapter {
    /// What it sends with the transfer that starts.
    pub fn sends(&self) -> u32 {
        match self.talk {
            Talk::Name => u32::from(NAME[usize::from(self.letter)]) << 16 | u32::from(!self.heard),
            Talk::Answer { at } | Talk::Tells { at } => self.words.get(usize::from(at)).copied().unwrap_or(IDLE),
            _ => IDLE,
        }
    }

    /// What the console sent in the transfer that ends. True: a command is
    /// whole.
    pub fn hears(&mut self, word: u32) -> bool {
        match self.talk {
            Talk::Name => {
                let (low, high) = (word as u16, (word >> 16) as u16);
                let last = usize::from(self.letter) + 1 == NAME.len();
                if last && low == NAME[4] {
                    self.talk = Talk::Command { left: 0 };
                } else if !last && low == NAME[usize::from(self.letter)] && high == !low && self.heard == low {
                    self.letter += 1;
                }
                self.heard = low;
            }
            Talk::Command { left: 0 } => {
                if word >> 16 == COMMAND >> 16 {
                    self.words = vec![word];
                    self.takes((word >> 8) as u8);
                }
            }
            Talk::Command { left } => {
                self.words.push(word);
                self.takes(left - 1);
            }
            Talk::Answer { at } => {
                self.talk = if usize::from(at) + 1 < self.words.len() {
                    Talk::Answer { at: at + 1 }
                } else if self.then_waits {
                    Talk::Waits
                } else {
                    Talk::Command { left: 0 }
                };
                if std::mem::take(&mut self.then_waits) && self.talk == Talk::Waits {
                    self.waited = 0;
                    self.news();
                }
            }
            Talk::Tells { at } => {
                // (The last is for the console's word that it heard.)
                self.talk = if usize::from(at) < self.words.len() {
                    Talk::Tells { at: at + 1 }
                } else {
                    Talk::Command { left: 0 }
                };
            }
            Talk::Waits => {}
        }
        self.asked
    }

    fn takes(&mut self, left: u8) {
        self.talk = Talk::Command { left };
        self.asked = left == 0;
    }

    /// The clock is its own: it has something to tell.
    pub fn is_ready(&self) -> bool {
        matches!(self.talk, Talk::Tells { .. })
    }

    /// The wire that resets it was up.
    pub fn reset(&mut self) {
        *self = Self {
            id: self.id,
            ..Self::default()
        };
    }

    /// A frame went by.
    pub fn frame(&mut self) {
        if self.talk == Talk::Waits {
            self.waited += 1;
            let most = self.setup & 0xFF;
            if most > 0 && self.waited >= most {
                self.tell(0x27, None);
            }
        }
    }

    fn tell(&mut self, what: u8, more: Option<u32>) {
        self.news = Some((what, more));
        self.news();
    }

    fn news(&mut self) {
        if self.talk == Talk::Waits
            && let Some((what, more)) = self.news.take()
        {
            self.words = vec![COMMAND | u32::from(more.is_some()) << 8 | u32::from(what)];
            self.words.extend(more);
            self.talk = Talk::Tells { at: 0 };
        }
    }

    fn answer(&mut self, command: u8, words: &[u32]) {
        self.words = vec![COMMAND | (words.len() as u32) << 8 | u32::from(command | 0x80)];
        self.words.extend(words);
        self.talk = Talk::Answer { at: 0 };
    }

    /// The place the next to join would have.
    fn free(&self) -> Option<u8> {
        let most = 4 - (self.setup >> 16 & 3) as usize;
        let open = self.role == (Role::Serves { open: true });
        (0..most).find(|&k| open && self.places[k].is_none()).map(|k| k as u8)
    }

    /// Those who joined, as they are listed.
    fn joined(&self) -> Vec<u32> {
        let all = self.places.iter().enumerate();
        all.filter_map(|(k, id)| Some((k as u32) << 16 | u32::from((*id)?)))
            .collect()
    }

    pub fn is_whole(&self) -> bool {
        usize::from(self.letter) < NAME.len() && self.words.len() <= 256 && !self.asked
    }
}

/// A new name, which no other of them has.
fn name(all: &[Adapter], k: usize) -> u16 {
    let mut id = all[k].id;
    loop {
        // (A walk through all numbers, from another start for each console.)
        id = id.wrapping_mul(0x6255).wrapping_add(0x3619).wrapping_add(2 * k as u16);
        if id != 0 && all.iter().all(|a| a.id != id) {
            return id;
        }
    }
}

/// Does what the `k`th's console asked.
fn obey(all: &mut [Adapter], k: usize) {
    let words = std::mem::take(&mut all[k].words);
    all[k].asked = false;
    let Some((&first, given)) = words.split_first() else {
        return;
    };
    let (command, one) = (first as u8, given.first().copied().unwrap_or(0));
    let position = |all: &[Adapter], id: u16| all.iter().position(|a| a.id == id);
    let role = all[k].role;
    let mut answer = Vec::new();
    match command {
        // (Turns it back to what it was when plugged in.)
        0x10 => {
            leave(all, k, 1);
            all[k] = Adapter {
                id: all[k].id,
                letter: all[k].letter,
                ..Adapter::default()
            };
        }
        0x11 => {
            let (Role::Joined { place, .. } | Role::Joins { place: Some(place), .. }) = role else {
                let there = all[k].places.iter().enumerate().filter(|(_, p)| p.is_some());
                answer.push(there.fold(0, |v, (i, _)| v | 0xFF << (8 * i)));
                return all[k].answer(command, &answer);
            };
            answer.push(0xFF << (8 * place));
        }
        0x12 => answer.push(VERSION),
        0x13 => {
            let (state, place) = match role {
                Role::Idle => (0, 0),
                Role::Serves { open } => (1 + u32::from(open), 0),
                Role::Searches => (3, 0),
                Role::Joins { .. } => (4, 0),
                Role::Joined { place, .. } => (5, 1 << place),
            };
            let id = if matches!(role, Role::Serves { .. } | Role::Joined { .. }) {
                all[k].id
            } else {
                0
            };
            answer.push(state << 24 | place << 16 | u32::from(id));
        }
        0x14 => {
            answer.push(all[k].free().map_or(0xFF, u32::from));
            answer.append(&mut all[k].joined());
        }
        0x15 => {
            if matches!(role, Role::Serves { .. }) {
                answer.extend(all[k].about);
                answer.push(all[k].setup);
            } else {
                answer.extend([0; 6]);
            }
            answer.push(0x101);
        }
        0x16 => {
            for (to, word) in all[k].about.iter_mut().zip(given) {
                *to = *word;
            }
        }
        0x17 => all[k].setup = one,
        0x19 => {
            if !matches!(role, Role::Serves { .. }) {
                leave(all, k, 1);
                all[k].id = name(all, k);
            }
            all[k].role = Role::Serves { open: true };
        }
        0x1A | 0x1B => {
            if !matches!(role, Role::Serves { .. }) {
                return refuse(&mut all[k], 1);
            }
            answer = all[k].joined();
            if command == 0x1B {
                all[k].role = Role::Serves { open: false };
            }
        }
        0x1C => {
            // (One that served in vain may turn to searching as it is.)
            let busy = all[k].places.iter().any(Option::is_some) || role == (Role::Serves { open: true });
            if busy || matches!(role, Role::Joined { .. }) {
                return refuse(&mut all[k], 1);
            }
            all[k].role = Role::Searches;
        }
        0x1D | 0x1E => {
            if role != Role::Searches {
                return refuse(&mut all[k], 1);
            }
            let open = |a: &&Adapter| a.role == (Role::Serves { open: true });
            for a in all.iter().filter(open).take(4) {
                answer.push(a.free().map_or(0xFF, u32::from) << 16 | u32::from(a.id));
                answer.extend(a.about);
            }
            if command == 0x1E {
                all[k].role = Role::Idle;
            }
        }
        0x1F => {
            leave(all, k, 1);
            let (host, id) = (one as u16, name(all, k));
            all[k].id = id;
            let there = position(all, host).filter(|&h| h != k);
            let place = there.and_then(|h| Some((h, all[h].free()?)));
            if let Some((h, place)) = place {
                all[h].places[usize::from(place)] = Some(id);
                all[h].came[usize::from(place)].clear();
            }
            all[k].came = Default::default();
            all[k].goes = None;
            all[k].role = Role::Joins {
                host,
                place: place.map(|(_, place)| place),
            };
        }
        0x20 | 0x21 => {
            let id = u32::from(all[k].id);
            answer.push(match role {
                Role::Joins {
                    host,
                    place: Some(place),
                } => {
                    if command == 0x21 {
                        all[k].role = Role::Joined { host, place };
                    }
                    u32::from(place) << 16 | id
                }
                Role::Joined { place, .. } => u32::from(place) << 16 | id,
                // (No such place: it could not.)
                Role::Joins { .. } => {
                    if command == 0x21 {
                        all[k].role = Role::Idle;
                    }
                    4 << 16
                }
                _ => return refuse(&mut all[k], 1),
            });
        }
        0x24 | 0x25 => {
            let bytes: Vec<u8> = given.iter().skip(1).flat_map(|w| w.to_le_bytes()).collect();
            match role {
                Role::Serves { .. } => {
                    let size = (one as usize & 0x7F).min(MOST_SERVED);
                    // (Without the rest: the same again.)
                    let mut packet = if bytes.is_empty() {
                        std::mem::take(&mut all[k].sent)
                    } else {
                        bytes
                    };
                    packet.resize(size, 0);
                    all[k].sent = packet;
                    send(all, k);
                }
                Role::Joined { place, .. } | Role::Joins { place: Some(place), .. } => {
                    let size = (one >> (8 + 5 * u32::from(place))) as usize & 0x1F;
                    let mut packet = bytes;
                    packet.resize(size.min(MOST_JOINED), 0);
                    all[k].goes = Some(packet);
                }
                _ => return refuse(&mut all[k], 1),
            }
            if command == 0x25 {
                wait(&mut all[k]);
            }
        }
        0x26 => {
            let came = std::mem::take(&mut all[k].came);
            all[k].news.take_if(|n| n.0 == 0x28);
            let sizes = if matches!(role, Role::Serves { .. }) {
                let all = came.iter().enumerate();
                all.fold(0, |v, (i, c)| v | (c.len() as u32) << (8 + 5 * i))
            } else {
                came[0].len() as u32
            };
            let bytes = came.concat();
            if sizes != 0 {
                answer.push(sizes);
            }
            answer.extend(bytes.chunks(4).map(|c| {
                let mut word = [0; 4];
                word[..c.len()].copy_from_slice(c);
                u32::from_le_bytes(word)
            }));
        }
        0x27 | 0x35 => all[k].then_waits = true,
        0x37 => {
            if matches!(role, Role::Serves { .. }) {
                send(all, k);
            }
            wait(&mut all[k]);
        }
        0x30 => match role {
            Role::Serves { .. } => {
                for place in (0..4).filter(|p| one >> p & 1 != 0) {
                    let gone = all[k].places[place].take();
                    all[k].came[place].clear();
                    if let Some(a) = gone.and_then(|id| position(all, id)) {
                        lose(&mut all[a], 0);
                    }
                }
            }
            Role::Joined { place, .. } | Role::Joins { place: Some(place), .. } if one >> place & 1 != 0 => {
                all[k].role = Role::Idle;
            }
            _ => {}
        },
        // (Taking up a lost connection again: none is lost for a moment.)
        0x32 => {}
        0x33 | 0x34 => answer.push(1),
        0x3D => {
            leave(all, k, 1);
            all[k].reset();
        }
        _ => return refuse(&mut all[k], 2),
    }
    all[k].answer(command, &answer);
}

/// After a packet: the one that serves is told at once that it went.
fn wait(a: &mut Adapter) {
    a.then_waits = true;
    if matches!(a.role, Role::Serves { .. }) {
        a.news = Some((0x28, None));
    }
}

fn refuse(a: &mut Adapter, why: u32) {
    a.answer(0x6E, &[why]);
}

/// The one that serves sends its packet, and gets those of the others.
fn send(all: &mut [Adapter], k: usize) {
    let (packet, places) = (all[k].sent.clone(), all[k].places);
    for (place, id) in places.iter().enumerate() {
        let Some(a) = id.and_then(|id| all.iter().position(|a| a.id == id && a.serves(all[k].id, place))) else {
            continue;
        };
        all[a].came[0].clone_from(&packet);
        if let Some(theirs) = all[a].goes.take() {
            all[k].came[place] = theirs;
        }
        all[a].tell(0x28, None);
    }
    all[k].sent = packet;
}

impl Adapter {
    /// It is at this place of that one's.
    fn serves(&self, by: u16, at: usize) -> bool {
        matches!(self.role, Role::Joined { host, place } | Role::Joins { host, place: Some(place) }
            if host == by && usize::from(place) == at)
    }
}

/// It no longer serves, and those who joined it lose it.
fn leave(all: &mut [Adapter], k: usize, why: u32) {
    for id in std::mem::take(&mut all[k].places).into_iter().flatten() {
        if let Some(a) = all.iter_mut().find(|a| a.id == id) {
            lose(a, why);
        }
    }
    all[k].role = Role::Idle;
}

fn lose(a: &mut Adapter, why: u32) {
    if let Role::Joined { place, .. } | Role::Joins { place: Some(place), .. } = a.role {
        a.role = Role::Idle;
        a.tell(0x29, Some(why << 8 | 1 << place));
    }
}

/// The adapters' part of a `Link`, after the `k`th console did something.
pub fn serve(consoles: &mut [System], k: usize) {
    let mut all: Vec<Adapter> = consoles
        .iter_mut()
        .map(|c| c.bus.adapter.take().unwrap_or_default())
        .collect();
    settle(&mut all, k);
    for (c, a) in consoles.iter_mut().zip(all) {
        c.bus.adapter = Some(a);
        c.bus.follow_adapter();
    }
}

fn settle(all: &mut [Adapter], k: usize) {
    if all[k].asked {
        obey(all, k);
    }
    // (Who was reset, or is gone.)
    for i in 0..all.len() {
        if let Role::Joined { host, place }
        | Role::Joins {
            host,
            place: Some(place),
        } = all[i].role
        {
            let there = |a: &Adapter| a.id == host && a.places[usize::from(place)] == Some(all[i].id);
            if !all.iter().any(there) {
                lose(&mut all[i], 1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A transfer of the `k`th's console: what it gets.
    fn pass(all: &mut [Adapter], k: usize, word: u32) -> u32 {
        let got = all[k].sends();
        all[k].hears(word);
        settle(all, k);
        got
    }

    /// A command: the words answered, after the first.
    fn ask(all: &mut [Adapter], k: usize, command: u32, words: &[u32]) -> Vec<u32> {
        pass(all, k, COMMAND | (words.len() as u32) << 8 | command);
        for word in words {
            pass(all, k, *word);
        }
        let first = pass(all, k, IDLE);
        assert_eq!(first & 0xFFFF_00FF, COMMAND | command | 0x80, "of {command:x}");
        (0..first >> 8 & 0xFF).map(|_| pass(all, k, IDLE)).collect()
    }

    fn logged_in(count: usize) -> Vec<Adapter> {
        let mut all = vec![Adapter::default(); count];
        for k in 0..count {
            let mut got = 0;
            let mut low = NAME[0];
            for _ in 0..20 {
                // (As the consoles' library does.)
                got = pass(&mut all, k, !got & 0xFFFF_0000 | u32::from(low));
                if got >> 16 == u32::from(low) && got as u16 == !low {
                    match NAME.iter().position(|n| *n == low) {
                        Some(4) => break,
                        Some(i) => low = NAME[i + 1],
                        None => unreachable!(),
                    }
                }
            }
            assert_eq!(all[k].talk, Talk::Command { left: 0 }, "got {got:08x}");
        }
        all
    }

    #[test]
    fn packets() {
        let mut all = logged_in(3);
        ask(&mut all, 0, 0x16, &[1, 2, 3, 4, 5, 6]);
        ask(&mut all, 0, 0x17, &[0x003C_0420]);
        ask(&mut all, 0, 0x19, &[]);
        for k in [1, 2] {
            ask(&mut all, k, 0x1C, &[]);
            let found = ask(&mut all, k, 0x1D, &[]);
            assert_eq!((found[0] >> 16, &found[1..]), (k as u32 - 1, &[1, 2, 3, 4, 5, 6][..]));
            ask(&mut all, k, 0x1E, &[]);
            ask(&mut all, k, 0x1F, &[found[0] & 0xFFFF]);
            assert_eq!(ask(&mut all, k, 0x20, &[])[0] >> 16, k as u32 - 1);
            ask(&mut all, k, 0x21, &[]);
        }
        assert_eq!(ask(&mut all, 0, 0x1B, &[]).len(), 2);
        // The second waits, the third does not.
        ask(&mut all, 1, 0x24, &[3 << 8, 0x0033_2211]);
        ask(&mut all, 2, 0x24, &[2 << 13, 0x0000_5544]);
        ask(&mut all, 1, 0x27, &[]);
        assert!(!all[1].is_ready());
        ask(&mut all, 0, 0x24, &[5, 0x4433_2211, 0x55]);
        assert!(all[1].is_ready());
        assert_eq!(pass(&mut all, 1, IDLE), COMMAND | 0x28);
        pass(&mut all, 1, COMMAND | 0xA8);
        assert!(!all[1].is_ready());
        for k in [1, 2] {
            assert_eq!(ask(&mut all, k, 0x26, &[]), [5, 0x4433_2211, 0x55]);
            assert_eq!(ask(&mut all, k, 0x26, &[]), []);
        }
        assert_eq!(ask(&mut all, 0, 0x26, &[]), [3 << 8 | 2 << 13, 0x4433_2211, 0x55]);
        // Nothing comes: told after so many frames. Then the first is gone.
        ask(&mut all, 1, 0x27, &[]);
        (0..0x1F).for_each(|_| all[1].frame());
        assert!(!all[1].is_ready());
        all[0].reset();
        settle(&mut all, 0);
        assert_eq!(pass(&mut all, 1, IDLE), COMMAND | 0x129);
        assert_eq!(pass(&mut all, 1, IDLE), 0x101);
        pass(&mut all, 1, COMMAND | 0xA9);
        assert_eq!(ask(&mut all, 1, 0x13, &[]), [0]);
    }
}
