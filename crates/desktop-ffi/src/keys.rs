//! The keyboard as a controller: the web app's layout, by the keys' places
//! (Linux's evdev codes). Split like the controller: the left hand has the
//! left stick (W A S D: the directions, for games that read no stick) and
//! L1, L2; the right hand the face buttons in their diamond (I J K L) and
//! R1, R2, or the directions (the arrows). The mouse's buttons too, while
//! the game has it. A Nintendo 64's controller, whose buttons are others, has
//! a layout of its own (as on the website: frontend/src/input.ts).

use texel_desktop::player::pads::Pad;

/// Key, button (its place in `pads::BUTTONS`).
const KEYS: [(u32, u8); 20] = [
    (103, 4), // The arrows.
    (105, 7),
    (108, 6),
    (106, 5),
    (23, 12),    // I: Triangle
    (36, 15),    // J: Square
    (37, 14),    // K: Cross
    (38, 13),    // L: Circle
    (16, 10),    // Q: L1
    (18, 11),    // E: R1
    (2, 8),      // 1: L2
    (4, 9),      // 3: R2
    (28, 3),     // Enter: Start
    (54, 0),     // Right Shift: Select
    (14, 0),     // Backspace: Select
    (46, 1),     // C: L3
    (47, 2),     // V: R3
    (0x110, 11), // The mouse's left button: R1
    (0x111, 10), // Right: L1
    (0x112, 2),  // Middle: R3
];

/// The Nintendo 64's (its buttons' places: `texel_n64::console`).
const N64: [(u32, u8); 18] = [
    (103, 12), // The arrows: C.
    (105, 1),
    (108, 2),
    (106, 13),
    (20, 4), // T, F, G, H: the directions.
    (33, 7),
    (34, 6),
    (35, 5),
    (36, 15),    // J: B
    (37, 14),    // K: A
    (57, 8),     // Space: Z
    (16, 10),    // Q: L
    (18, 11),    // E: R
    (28, 3),     // Enter: Start
    (14, 0),     // Backspace: back in time
    (0x110, 11), // The mouse's left button: R
    (0x111, 10), // Right: L
    (0x112, 2),  // Middle: C down
];

/// The left stick's keys: W, A, S, D.
const STICK: [u32; 4] = [17, 30, 31, 32];

/// The keys held, of those that play.
pub struct Keys {
    held: Vec<u32>,
    layout: &'static [(u32, u8)],
}

impl Default for Keys {
    fn default() -> Self {
        Self {
            held: Vec::new(),
            layout: &KEYS,
        }
    }
}

impl Keys {
    /// For another game: of a Nintendo 64, or not. None is held.
    pub fn begin(&mut self, n64: bool) {
        self.held.clear();
        self.layout = if n64 { &N64 } else { &KEYS };
    }

    pub fn key(&mut self, code: u32, pressed: bool) -> bool {
        if !STICK.contains(&code) && !self.layout.iter().any(|(k, _)| *k == code) {
            return false;
        }
        self.held.retain(|k| *k != code);
        if pressed {
            self.held.push(code);
        }
        true
    }

    pub fn clear(&mut self) {
        self.held.clear();
    }

    pub fn pad(&self) -> Pad {
        let held = self.layout.iter().filter(|(k, _)| self.held.contains(k));
        let [up, left, down, right] = STICK.map(|k| i16::from(self.held.contains(&k)));
        let (x, y) = (right - left, down - up);
        // As far to the corners as to the sides: a stick moves in a circle.
        let far = if x != 0 && y != 0 { 90 } else { 127 };
        let place = |v: i16| (128 + v * far) as u8;
        Pad {
            buttons: held.fold(0, |m, (_, b)| m | 1 << b),
            axes: [place(x), place(y), 128, 128],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_keys_of_a_button_are_both_released() {
        let mut k = Keys::default();
        assert!(k.key(14, true) && k.key(54, true) && k.key(37, true));
        assert_eq!(k.pad().buttons, 1 | 1 << 14);
        k.key(14, false);
        assert_eq!(k.pad().buttons, 1 | 1 << 14);
        k.key(54, false);
        assert_eq!(k.pad().buttons, 1 << 14);
        assert!(!k.key(1, true));
        k.clear();
        assert_eq!(k.pad(), Pad::default());
    }

    #[test]
    fn the_nintendo_64_has_its_own() {
        let mut k = Keys::default();
        k.begin(true);
        assert!(k.key(57, true) && k.key(17, true) && !k.key(23, true));
        assert_eq!((k.pad().buttons, k.pad().axes), (1 << 8, [128, 1, 128, 128]));
        k.begin(false);
        assert!(!k.key(57, true) && k.pad() == Pad::default());
    }

    #[test]
    fn wasd_is_the_left_stick() {
        let mut k = Keys::default();
        k.key(17, true);
        assert_eq!(k.pad().axes, [128, 1, 128, 128]);
        k.key(32, true);
        assert_eq!(k.pad().axes, [218, 38, 128, 128]);
        // Opposite ones: none.
        k.key(31, true);
        assert_eq!(k.pad().axes, [255, 128, 128, 128]);
        assert_eq!(k.pad().buttons, 0);
    }
}
