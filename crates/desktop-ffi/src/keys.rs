//! The keyboard as a controller: the web app's layout, by the keys' places
//! (Linux's evdev codes). Split like the controller: the left hand has the
//! directions (W A S D, or the arrows) and L1, L2; the right hand the face
//! buttons in their diamond (I J K L) and R1, R2.

use texel_desktop::player::pads::Pad;

/// Key, button (its place in `pads::BUTTONS`).
const KEYS: [(u32, u8); 19] = [
    (17, 4),  // W: Up
    (30, 7),  // A: Left
    (31, 6),  // S: Down
    (32, 5),  // D: Right
    (103, 4), // The arrows.
    (105, 7),
    (108, 6),
    (106, 5),
    (23, 12), // I: Triangle
    (36, 15), // J: Square
    (37, 14), // K: Cross
    (38, 13), // L: Circle
    (16, 10), // Q: L1
    (18, 11), // E: R1
    (2, 8),   // 1: L2
    (4, 9),   // 3: R2
    (28, 3),  // Enter: Start
    (54, 0),  // Right Shift: Select
    (14, 0),  // Backspace: Select
];

/// The keys held.
#[derive(Default)]
pub struct Keys(Vec<u32>);

impl Keys {
    pub fn key(&mut self, code: u32, pressed: bool) -> bool {
        if !KEYS.iter().any(|(k, _)| *k == code) {
            return false;
        }
        self.0.retain(|k| *k != code);
        if pressed {
            self.0.push(code);
        }
        true
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub fn pad(&self) -> Pad {
        let held = KEYS.iter().filter(|(k, _)| self.0.contains(k));
        Pad {
            buttons: held.fold(0, |m, (_, b)| m | 1 << b),
            ..Pad::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_keys_of_a_button_are_both_released() {
        let mut k = Keys::default();
        assert!(k.key(17, true) && k.key(103, true) && k.key(37, true));
        assert_eq!(k.pad().buttons, 1 << 4 | 1 << 14);
        k.key(17, false);
        assert_eq!(k.pad().buttons, 1 << 4 | 1 << 14);
        k.key(103, false);
        assert_eq!(k.pad().buttons, 1 << 14);
        assert!(!k.key(1, true));
        k.clear();
        assert_eq!(k.pad(), Pad::default());
    }
}
