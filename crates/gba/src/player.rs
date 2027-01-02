//! The Game Boy Player, a Game Boy Advance under a GameCube: games that know
//! it show its logo, see all four directions pressed at once for one frame in
//! three, and then have the controller vibrate through the serial port. Only
//! with nothing plugged in there.

use serde::{Deserialize, Serialize};

use crate::{FRAME, WIDTH};

/// Of the picture with its logo, the same in every game (`hash`).
const LOGO: u64 = 0xD6CB_6151_8292_F68A;
/// All four directions.
const KEYS: u16 = 0xF0;
/// What it sends, one a frame, and what the game answers, each with the next:
/// "NINTENDO" two letters at a time and their opposite, then its own.
const TALK: [(u32, u32); 12] = [
    (0x0000_494E, 0x494E_B6B1),
    (0xB6B1_494E, 0x544E_B6B1),
    (0xB6B1_544E, 0x544E_ABB1),
    (0xABB1_544E, 0x4E45_ABB1),
    (0xABB1_4E45, 0x4E45_B1BA),
    (0xB1BA_4E45, 0x4F44_B1BA),
    (0xB1BA_4F44, 0x4F44_B0BB),
    (0xB0BB_4F44, 0x8000_B0BB),
    (0xB0BB_8002, 0x1000_0010),
    (0x1000_0010, 0x2000_0013),
    (0x2000_0013, 0x4000_0004),
    (0x3000_0003, 0x4000_0004),
];
const VIBRATE: u32 = 0x4000_0026;

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Player {
    /// The game has shown the logo: the port is the player's.
    known: bool,
    /// Frames of the logo so far.
    shown: u32,
    /// All directions are pressed.
    pressed: bool,
    /// Where `TALK` is.
    step: u8,
    /// Until when the controller vibrates, unless told again.
    until: u64,
}

impl Player {
    /// A picture ended.
    pub fn look(&mut self, picture: &[u16]) {
        let logo = hash(picture) == LOGO;
        self.known |= logo;
        self.shown = if logo { self.shown + 1 } else { 0 };
        self.pressed = self.shown > 0 && self.shown.is_multiple_of(3);
    }

    /// The keys it presses itself.
    pub fn keys(&self) -> u16 {
        if self.pressed { KEYS } else { 0 }
    }

    pub fn is_known(&self) -> bool {
        self.known
    }

    /// What it sends next.
    pub fn sends(&self) -> u32 {
        TALK[usize::from(self.step).min(TALK.len() - 1)].0
    }

    /// The game's answer, which came with that.
    pub fn hears(&mut self, answer: u32, now: u64) {
        let last = TALK.len() as u8 - 1;
        // (To what was sent before.)
        let wanted = usize::from(self.step)
            .checked_sub(1)
            .map(|i| TALK[i.min(TALK.len() - 1)].1);
        if self.step == last && answer >> 8 == VIBRATE >> 8 {
            self.until = if answer == VIBRATE {
                now + 4 * u64::from(FRAME)
            } else {
                0
            };
            return;
        }
        self.step = match wanted {
            Some(wanted) if wanted != answer => 0,
            _ => (self.step + 1).min(last),
        };
    }

    pub fn vibrates(&self, now: u64) -> bool {
        now < self.until
    }

    pub fn is_whole(&self) -> bool {
        usize::from(self.step) < TALK.len()
    }
}

fn hash(picture: &[u16]) -> u64 {
    // (Nearly every picture is another one from these pixels on: white, and
    // one of a letter.)
    let white = |x: usize, y: usize| picture.get(y * WIDTH + x) == Some(&0x7FFF);
    if !white(0, 0) || !white(239, 159) || !white(47, 75) || white(55, 75) {
        return 0;
    }
    picture.iter().fold(0xCBF2_9CE4_8422_2325, |h: u64, &p| {
        (h ^ u64::from(p)).wrapping_mul(0x0100_0000_01B3)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_talks_then_vibrates() {
        let mut p = Player {
            known: true,
            ..Player::default()
        };
        // (Whatever was there first.)
        let mut answer = 0;
        for (sent, next) in TALK {
            assert_eq!(p.sends(), sent);
            p.hears(answer, 0);
            answer = next;
        }
        p.hears(answer, 0);
        assert!(!p.vibrates(0));
        p.hears(VIBRATE, 0);
        assert!(p.vibrates(0) && !p.vibrates(5 * u64::from(FRAME)));
        p.hears(VIBRATE, 0);
        p.hears(0x4000_0015, 0);
        assert!(!p.vibrates(0));
        // The game starts again.
        p.hears(0x494E_FFFC, 0);
        assert_eq!(p.sends(), TALK[0].0);
    }

    #[test]
    fn a_picture_that_is_not_its_logo() {
        let mut p = Player::default();
        p.look(&vec![0x7FFF; WIDTH * crate::HEIGHT]);
        assert!(!p.is_known() && p.keys() == 0);
    }
}
