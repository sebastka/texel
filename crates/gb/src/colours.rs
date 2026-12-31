//! The colours a Game Boy Color gives the games made for the first Game Boy:
//! it knows Nintendo's by their titles, and gives the others the same ones.
//! Found by running the console's boot ROM over every sum a title can have
//! (see the test).

use crate::cart::Header;

/// Four colours (15 bits), from the lightest shade to the darkest.
type Four = [u16; 4];

#[rustfmt::skip]
const FOURS: [Four; 30] = [
    [0x7FFF, 0x1BEF, 0x6180, 0x0000],
    [0x7FFF, 0x421F, 0x1CF2, 0x0000],
    [0x7FFF, 0x32BF, 0x00D0, 0x0000],
    [0x7FFF, 0x7E8C, 0x7C00, 0x0000],
    [0x7FFF, 0x1BEF, 0x0200, 0x0000],
    [0x7FFF, 0x6E31, 0x454A, 0x0000],
    [0x231F, 0x035F, 0x00F2, 0x0009],
    [0x7FFF, 0x03FF, 0x001F, 0x0000],
    [0x7FFF, 0x7EEB, 0x001F, 0x7C00],
    [0x7FFF, 0x027F, 0x001F, 0x0000],
    [0x7E74, 0x03FF, 0x0180, 0x0000],
    [0x299F, 0x001A, 0x000C, 0x0000],
    [0x7C00, 0x7FFF, 0x3FFF, 0x7E00],
    [0x0000, 0x4200, 0x037F, 0x7FFF],
    [0x7FFF, 0x03EF, 0x01D6, 0x0000],
    [0x036A, 0x021F, 0x03FF, 0x7FFF],
    [0x7FFF, 0x7FFF, 0x7E8C, 0x7C00],
    [0x7FFF, 0x03EA, 0x011F, 0x0000],
    [0x7ED6, 0x4BFF, 0x2175, 0x0000],
    [0x0000, 0x7FFF, 0x421F, 0x1CF2],
    [0x03FF, 0x001F, 0x000C, 0x0000],
    [0x7FFF, 0x3FFF, 0x7E00, 0x001F],
    [0x7FFF, 0x5294, 0x294A, 0x0000],
    [0x7FFF, 0x42B5, 0x3DC8, 0x0000],
    [0x7FFF, 0x01DF, 0x0112, 0x0000],
    [0x7FFF, 0x033F, 0x0193, 0x0000],
    [0x7FFF, 0x03E0, 0x0206, 0x0120],
    [0x4FFF, 0x7ED2, 0x3A4C, 0x1CE0],
    [0x03ED, 0x7FFF, 0x255F, 0x0000],
    [0x67FF, 0x77AC, 0x1A13, 0x2D6B],
];

/// The background's, and the sprites' two (in `FOURS`). The first: of a game
/// the console does not know.
#[rustfmt::skip]
const SETS: [[u8; 3]; 45] = [
    [0, 1, 1], [2, 3, 4], [2, 2, 2], [5, 6, 6], [7, 7, 8], [1, 4, 1], [7, 7, 7], [4, 1, 3],
    [5, 6, 8], [9, 1, 1], [10, 11, 11], [10, 11, 12], [13, 13, 13], [4, 1, 1], [14, 1, 1], [15, 16, 1],
    [2, 3, 3], [3, 3, 1], [17, 1, 1], [9, 9, 8], [18, 19, 19], [3, 20, 4], [3, 1, 21], [22, 22, 22],
    [23, 24, 8], [3, 1, 3], [25, 25, 25], [1, 26, 3], [9, 9, 9], [27, 6, 1], [10, 10, 10], [23, 24, 23],
    [17, 17, 8], [5, 5, 6], [5, 1, 2], [2, 4, 3], [2, 4, 4], [0, 1, 0], [23, 24, 24], [5, 1, 1],
    [28, 16, 2], [29, 24, 3], [23, 2, 3], [5, 1, 5], [0, 1, 3],
];

/// A title's sum, its fourth letter where two games have the same sum (else
/// 0), and its set.
#[rustfmt::skip]
const GAMES: [(u8, u8, u8); 89] = [
    (0x01, 0, 1), (0x0C, 0, 2), (0x0D, b'E', 3), (0x0D, b'R', 4), (0x10, 0, 1), (0x14, 0, 5),
    (0x15, 0, 6), (0x16, 0, 2), (0x17, 0, 7), (0x18, b'K', 8), (0x19, 0, 9), (0x1D, 0, 10),
    (0x27, b'B', 11), (0x27, b'N', 7), (0x28, b'A', 12), (0x28, b'F', 13), (0x29, 0, 1), (0x34, 0, 14),
    (0x35, 0, 2), (0x36, 0, 15), (0x39, 0, 16), (0x3C, 0, 17), (0x3D, 0, 18), (0x3E, 0, 19),
    (0x43, 0, 16), (0x46, b'E', 20), (0x46, b'R', 21), (0x49, 0, 11), (0x4B, 0, 13), (0x4E, 0, 22),
    (0x52, 0, 1), (0x58, 0, 23), (0x59, 0, 24), (0x5C, 0, 11), (0x5D, 0, 1), (0x61, b'A', 7),
    (0x61, b'E', 25), (0x66, b'E', 14), (0x67, 0, 2), (0x68, 0, 1), (0x69, 0, 4), (0x6A, b'I', 18),
    (0x6A, b'K', 8), (0x6B, 0, 8), (0x6D, 0, 1), (0x6F, 0, 26), (0x70, 0, 27), (0x71, 0, 28),
    (0x75, 0, 2), (0x86, 0, 29), (0x88, 0, 30), (0x8B, 0, 7), (0x8C, 0, 31), (0x90, 0, 13),
    (0x92, 0, 2), (0x95, 0, 32), (0x97, 0, 16), (0x99, 0, 2), (0x9A, 0, 13), (0x9C, 0, 33),
    (0x9D, 0, 34), (0xA2, 0, 35), (0xA5, b'A', 12), (0xA5, b'R', 36), (0xA8, 0, 29), (0xAA, 0, 37),
    (0xB3, b'B', 11), (0xB3, b'R', 32), (0xB3, b'U', 38), (0xB7, 0, 2), (0xBD, 0, 13), (0xBF, b' ', 39),
    (0xBF, b'C', 40), (0xC6, b'A', 24), (0xC9, 0, 41), (0xCE, 0, 40), (0xD1, 0, 40), (0xD3, b'I', 42),
    (0xD3, b'R', 43), (0xDB, 0, 6), (0xE0, 0, 19), (0xE8, 0, 12), (0xF0, 0, 40), (0xF2, 0, 4),
    (0xF4, b' ', 14), (0xF4, b'-', 44), (0xF6, 0, 1), (0xF7, 0, 35), (0xFF, 0, 28),
];

/// Whether the console looks a game up: Nintendo's only.
fn known_maker(rom: &[u8]) -> bool {
    rom[0x14B] == 1 || rom[0x14B] == 0x33 && rom[0x144..0x146] == *b"01"
}

/// The sum of a game's title, as the console leaves it in B; 0: not one it
/// looks up.
pub fn title_sum(rom: &[u8]) -> u8 {
    if !known_maker(rom) {
        return 0;
    }
    rom[0x134..0x144].iter().fold(0, |s, b| s.wrapping_add(*b))
}

/// The colours of the background, and of the sprites' two palettes.
pub fn colours(rom: &[u8]) -> [Four; 3] {
    debug_assert!(Header::read(rom).is_ok());
    let sum = title_sum(rom);
    let set = GAMES
        .iter()
        .find(|(s, letter, _)| known_maker(rom) && *s == sum && (*letter == 0 || *letter == rom[0x137]))
        .map_or(0, |g| g.2);
    SETS[usize::from(set)].map(|f| FOURS[usize::from(f)])
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::{Model, System};

    fn cartridge(sum: u8, letter: u8, maker: u8) -> Vec<u8> {
        let mut rom = vec![0; 0x8000];
        rom[0x104..0x134].copy_from_slice(&crate::cart::LOGO);
        rom[0x134] = sum.wrapping_sub(letter);
        rom[0x137] = letter;
        rom[0x14B] = maker;
        rom[0x14D] = rom[0x134..0x14D]
            .iter()
            .fold(0, |s: u8, b| s.wrapping_sub(*b).wrapping_sub(1));
        rom
    }

    fn given(system: &System) -> [Four; 3] {
        let palettes = &system.bus.ppu.palettes;
        [(0, 0), (1, 0), (1, 8)].map(|(which, at)| {
            std::array::from_fn(|i| {
                let at = at + 2 * i;
                u16::from_le_bytes([palettes[which][at], palettes[which][at + 1]])
            })
        })
    }

    #[test]
    fn a_game_starts_with_its_colours() {
        // Without the console's boot ROM: a known sum, a sum two games have,
        // another maker's.
        for (sum, letter, maker) in [
            (0x14, b'A', 1),
            (0x46, b'E', 1),
            (0x46, b'R', 1),
            (0x46, b'Z', 1),
            (0x14, b'A', 8),
        ] {
            let rom = cartridge(sum, letter, maker);
            let system = System::new(&rom, Model::Cgb, None).unwrap();
            assert_eq!(given(&system), colours(&rom));
        }
        assert_ne!(colours(&cartridge(0x46, b'E', 1)), colours(&cartridge(0x46, b'R', 1)));
        assert_eq!(colours(&cartridge(0x14, b'A', 8)), colours(&cartridge(0, b'A', 1)));
    }

    /// Against the console itself, a minute on many cores:
    /// `GBC_BOOT=<its boot ROM> cargo test --release -p texel-gb -- --ignored`
    #[test]
    #[ignore = "needs a Game Boy Color's boot ROM"]
    fn as_the_console_gives_them() {
        let boot = std::fs::read(std::env::var("GBC_BOOT").expect("GBC_BOOT")).unwrap();
        // Each sum with every letter some game is told apart by, and one more.
        let mut letters: Vec<u8> = GAMES.iter().map(|g| g.1).chain(*b"z").collect();
        letters.sort_unstable();
        letters.dedup();
        let next = AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..std::thread::available_parallelism().map_or(4, |n| n.get()) {
                s.spawn(|| {
                    loop {
                        let n = next.fetch_add(1, Ordering::Relaxed);
                        let Some(&letter) = letters.get(n / 256) else { return };
                        let rom = cartridge(n as u8, letter, 1);
                        let mut system = System::new(&rom, Model::Cgb, Some(&boot)).unwrap();
                        while system.bus.booting {
                            system.run_step();
                        }
                        assert_eq!(given(&system), colours(&rom), "{n:#x}");
                    }
                });
            }
        });
    }
}
