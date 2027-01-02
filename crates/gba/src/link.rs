//! Two to four consoles with a cable between them, or wireless adapters, run
//! in step: the first one leads.

use crate::sio::{Mode, Place, Sio};
use crate::wireless::{self, Adapter};
use crate::{Error, FRAME, System};

/// As many as a cable takes.
pub const MOST: usize = 4;
/// Without a cable, one runs so many cycles at once: packets take longer.
const AT_ONCE: i64 = 512;

pub struct Link {
    consoles: Vec<System>,
    /// How far each is ahead of the first, in cycles.
    ahead: Vec<i64>,
}

impl Link {
    pub fn new(first: System, second: System) -> Self {
        Self {
            consoles: vec![first, second],
            ahead: vec![0; 2],
        }
    }

    pub fn consoles(&self) -> &[System] {
        &self.consoles
    }

    pub fn consoles_mut(&mut self) -> &mut [System] {
        &mut self.consoles
    }

    /// One more, at the cable's end. False: it takes no more.
    pub fn add(&mut self, console: System) -> bool {
        if self.consoles.len() >= MOST {
            return false;
        }
        self.consoles.push(console);
        self.set_wireless(self.is_wireless());
        // (Where the one the furthest behind is.)
        self.ahead.push(self.least());
        true
    }

    /// Takes one away, not the first: those after it move up. What is left
    /// when that was the last one: the first, alone.
    pub fn remove(mut self, k: usize) -> Result<Self, Box<System>> {
        if k > 0 && k < self.consoles.len() {
            self.consoles.remove(k);
            self.ahead.remove(k);
        }
        if self.consoles.len() > 1 {
            return Ok(self);
        }
        let mut first = self.consoles.remove(0);
        set_adapter(&mut first, false);
        Err(Box::new(first))
    }

    /// Wireless adapters are plugged in instead of the cable.
    pub fn set_wireless(&mut self, on: bool) {
        self.consoles.iter_mut().for_each(|c| set_adapter(c, on));
    }

    pub fn is_wireless(&self) -> bool {
        self.consoles[0].bus.adapter.is_some()
    }

    fn least(&self) -> i64 {
        self.ahead.iter().copied().min().unwrap_or(0)
    }

    /// All run for a frame's time (their pictures end when they do).
    pub fn run_frame(&mut self) {
        let count = self.consoles.len();
        let wireless = self.is_wireless();
        // (Also after one was turned off and on, or loaded.)
        for (id, c) in self.consoles.iter_mut().enumerate() {
            if wireless {
                c.bus.sio.unplug();
            } else {
                c.bus.sio.plug(Place {
                    id: id as u8,
                    consoles: count as u8,
                });
            }
            c.bus.cable = true;
        }
        let mut left = i64::from(FRAME);
        while left > self.least() {
            // The one the furthest behind.
            let k = (0..count).min_by_key(|&k| self.ahead[k]).unwrap_or(0);
            // One that waits goes as far as the others, or as all may.
            let until = |j: usize| {
                let behind = (self.ahead[j] - self.ahead[k]).unsigned_abs();
                let other = &self.consoles[j].bus;
                if other.irq.halted {
                    behind.saturating_add(other.until_event())
                } else {
                    behind
                }
            };
            let limit = (0..count).filter(|&j| j != k).map(until).min().unwrap_or(1);
            let one = &mut self.consoles[k];
            let before = one.bus.now;
            if wireless {
                let most = before + limit.max(AT_ONCE as u64);
                while one.bus.now < most && !one.bus.cable {
                    one.run_on(most - one.bus.now);
                }
            } else {
                one.run_on(limit.max(1));
            }
            let ran = (one.bus.now - before) as i64;
            if k == 0 {
                self.ahead[1..].iter_mut().for_each(|a| *a -= ran);
                left -= ran;
            } else {
                self.ahead[k] += ran;
            }
            if std::mem::take(&mut one.bus.cable) {
                self.look(k);
            }
        }
        for c in &mut self.consoles {
            c.bus.cable = false;
            c.bus.done = false;
            c.end_frame();
        }
    }

    /// The port of one of them was written to.
    fn look(&mut self, k: usize) {
        if self.is_wireless() {
            return wireless::serve(&mut self.consoles, k);
        }
        let ports: Vec<Sio> = self.consoles.iter().map(|c| c.bus.sio.clone()).collect();
        for (j, c) in self.consoles.iter_mut().enumerate() {
            c.bus.sio.see(&ports, j);
            if j != k {
                c.bus.effects += 1;
            }
        }
        if !std::mem::take(&mut self.consoles[k].bus.sio.started) {
            return;
        }
        // (Those that wait for it, in the same mode.)
        let joins: Vec<usize> = (0..ports.len())
            .filter(|&j| j != k && ports[j].joins(&ports[k]))
            .collect();
        if joins.is_empty() {
            return;
        }
        let end = self.consoles[k].bus.until_transfer().min(u64::from(FRAME)) as i64;
        if ports[k].mode() == Mode::Multiplayer {
            let all = Sio::sent(&ports, k, &joins);
            self.consoles[k].bus.sio.bring(all);
            joins.iter().for_each(|&j| self.consoles[j].bus.sio.join(all));
        } else {
            self.consoles[k].bus.sio.bring(Sio::passed(&ports, k));
            joins
                .iter()
                .for_each(|&j| self.consoles[j].bus.sio.join(Sio::passed(&ports, j)));
        }
        for j in joins {
            let end = end + self.ahead[k] - self.ahead[j];
            self.consoles[j].bus.transfer(end.max(1) as u64);
        }
    }

    /// All the consoles', to go on from: each one's length, how far it is
    /// ahead, then the consoles. (The first one's is left out of it, and so
    /// is the last one's length.)
    pub fn save_state(&self) -> Vec<u8> {
        let states: Vec<_> = self.consoles.iter().map(System::save_state).collect();
        let mut out = Vec::new();
        for (state, ahead) in states.iter().zip(&self.ahead[1..]) {
            out.extend((state.len() as u32).to_le_bytes());
            out.extend(ahead.to_le_bytes());
        }
        states.iter().for_each(|s| out.extend(s));
        out
    }

    /// One of as many. (A state that does not load leaves them as they
    /// were.)
    pub fn load_state(&mut self, data: &[u8]) -> Result<(), Error> {
        let bad = || Error::BadState("not one of these linked consoles".to_owned());
        let (mut rest, mut lengths, mut all) = (data, Vec::new(), vec![0]);
        for _ in 1..self.consoles.len() {
            let (length, r) = rest.split_first_chunk::<4>().ok_or_else(bad)?;
            let (ahead, r) = r.split_first_chunk::<8>().ok_or_else(bad)?;
            let ahead = i64::from_le_bytes(*ahead);
            if ahead.unsigned_abs() > 64 * u64::from(FRAME) {
                return Err(bad());
            }
            lengths.push(u32::from_le_bytes(*length) as usize);
            all.push(ahead);
            rest = r;
        }
        let mut states = Vec::new();
        for length in lengths {
            let (state, r) = rest.split_at_checked(length).ok_or_else(bad)?;
            states.push(state);
            rest = r;
        }
        states.push(rest);
        let before: Vec<_> = self.consoles.iter().map(System::save_state).collect();
        for (k, state) in states.into_iter().enumerate() {
            if let Err(e) = self.consoles[k].load_state(state) {
                for (c, was) in self.consoles.iter_mut().zip(&before[..k]) {
                    c.load_state(was)?;
                }
                return Err(e);
            }
        }
        // (All of them have adapters, or none.)
        self.set_wireless(self.is_wireless());
        self.ahead = all;
        Ok(())
    }
}

fn set_adapter(c: &mut System, on: bool) {
    if on != c.bus.adapter.is_some() {
        c.bus.adapter = on.then(Adapter::default);
        c.bus.follow_adapter();
    }
}
