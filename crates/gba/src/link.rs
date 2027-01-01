//! Two consoles with a cable between them, run in step: the first one leads.

use crate::sio::Place;
use crate::{Error, FRAME, System};

pub struct Link {
    pub consoles: [System; 2],
    /// How far the second is ahead of the first, in cycles.
    ahead: i64,
}

impl Link {
    pub fn new(consoles: [System; 2]) -> Self {
        Self { consoles, ahead: 0 }
    }

    /// Both run for a frame's time (their pictures end when they do).
    pub fn run_frame(&mut self) {
        // (Also after one was turned off and on, or loaded.)
        for (id, c) in self.consoles.iter_mut().enumerate() {
            c.bus.sio.plug(Place {
                id: id as u8,
                consoles: 2,
            });
            c.bus.cable = true;
        }
        let mut left = i64::from(FRAME);
        while left > 0 || left > self.ahead {
            let second = self.ahead < 0;
            let [a, b] = &mut self.consoles;
            let (one, other) = if second { (b, a) } else { (a, b) };
            // One that waits goes as far as the other, or as both may.
            let behind = self.ahead.unsigned_abs();
            let limit = if other.bus.irq.halted {
                behind.saturating_add(other.bus.until_event())
            } else {
                behind
            };
            let before = one.bus.now;
            one.run_on(limit.max(1));
            let ran = (one.bus.now - before) as i64;
            if second {
                self.ahead += ran;
            } else {
                self.ahead -= ran;
                left -= ran;
            }
            if std::mem::take(&mut one.bus.cable) {
                self.look(second);
            }
        }
        for c in &mut self.consoles {
            c.bus.done = false;
            c.end_frame();
        }
    }

    /// The port of one of the two was written to.
    fn look(&mut self, second: bool) {
        // How far the one that wrote is ahead of the other.
        let ahead = if second { self.ahead } else { -self.ahead };
        let [a, b] = &mut self.consoles;
        let (one, other) = if second { (b, a) } else { (a, b) };
        one.bus.sio.see(&other.bus.sio);
        other.bus.sio.see(&one.bus.sio);
        other.bus.effects += 1;
        if std::mem::take(&mut one.bus.sio.started) && other.bus.sio.join(&mut one.bus.sio) {
            let end = one.bus.until_transfer().min(u64::from(FRAME)) as i64 + ahead;
            other.bus.transfer(end.max(1) as u64);
        }
    }

    /// Both consoles', to go on from.
    pub fn save_state(&self) -> Vec<u8> {
        let [a, b] = self.consoles.each_ref().map(System::save_state);
        let mut out = (a.len() as u32).to_le_bytes().to_vec();
        out.extend(self.ahead.to_le_bytes());
        out.extend(a);
        out.extend(b);
        out
    }

    /// (A state that does not load leaves them as they were.)
    pub fn load_state(&mut self, data: &[u8]) -> Result<(), Error> {
        let bad = || Error::BadState("not one of two linked consoles".to_owned());
        let (length, rest) = data.split_first_chunk::<4>().ok_or_else(bad)?;
        let (ahead, rest) = rest.split_first_chunk::<8>().ok_or_else(bad)?;
        let ahead = i64::from_le_bytes(*ahead);
        let first = rest.get(..u32::from_le_bytes(*length) as usize).ok_or_else(bad)?;
        if ahead.unsigned_abs() > 64 * u64::from(FRAME) {
            return Err(bad());
        }
        let before = self.consoles[0].save_state();
        self.consoles[0].load_state(first)?;
        if let Err(e) = self.consoles[1].load_state(&rest[first.len()..]) {
            self.consoles[0].load_state(&before)?;
            return Err(e);
        }
        self.ahead = ahead;
        Ok(())
    }
}
