//! Two consoles side by side, run in step: a cable between them, and light
//! from one's infrared port to the other's.

use crate::{FRAME, System};

pub struct Link {
    pub consoles: [System; 2],
    /// How far the second is ahead of the first, in clocks.
    ahead: i32,
}

impl Link {
    pub fn new(consoles: [System; 2]) -> Self {
        Self { consoles, ahead: 0 }
    }

    /// Both run for a frame's time (their pictures end when they do).
    pub fn run_frame(&mut self) {
        let mut left = FRAME as i32;
        while left > 0 || left > self.ahead {
            let second = self.ahead < 0;
            let [a, b] = &mut self.consoles;
            let (one, other) = if second { (b, a) } else { (a, b) };
            let (clocks, _) = one.advance();
            if let Some(sent) = one.bus.serial.sent.take() {
                let (answer, heard) = other.bus.serial.hear(sent);
                one.bus.serial.data = answer;
                if heard {
                    other.bus.if_ |= 8;
                }
            }
            other.bus.see_light(one.bus.light());
            if second {
                self.ahead += clocks as i32;
            } else {
                self.ahead -= clocks as i32;
                left -= clocks as i32;
            }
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
    pub fn load_state(&mut self, data: &[u8]) -> Result<(), crate::Error> {
        let bad = || crate::Error::BadState("not one of two linked consoles".to_owned());
        let (length, rest) = data.split_first_chunk::<4>().ok_or_else(bad)?;
        let (ahead, rest) = rest.split_first_chunk::<4>().ok_or_else(bad)?;
        let ahead = i32::from_le_bytes(*ahead);
        let first = rest.get(..u32::from_le_bytes(*length) as usize).ok_or_else(bad)?;
        if ahead.unsigned_abs() > FRAME {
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
