//! What plays a console's cartridges: `texel-cartridge`, and the Nintendo 64,
//! which is a crate of its own.

use texel_cartridge as cartridge;
use texel_library::platform::Platform;
use texel_n64::console::N64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Small(cartridge::Kind),
    N64,
}

impl Kind {
    pub(crate) fn of(p: Platform) -> Option<Self> {
        match p {
            Platform::N64 => Some(Self::N64),
            _ => cartridge::Kind::from_name(p.key())
                .filter(|_| p.is_cartridge())
                .map(Self::Small),
        }
    }

    pub(crate) fn open(self, rom: &[u8], start: &cartridge::Start, now: f64) -> Result<cartridge::Machine, String> {
        match self {
            Self::Small(kind) => cartridge::Machine::new(kind, rom, start, now),
            Self::N64 => Ok(cartridge::Machine::with(Box::new(N64::new(rom, start)?), start, now)),
        }
    }

    /// What can be linked to it: the same consoles, or what its Transfer
    /// Paks read.
    pub fn links(self) -> Self {
        match self {
            Self::N64 => Self::Small(cartridge::Kind::Gb),
            small @ Self::Small(_) => small,
        }
    }
}

/// See `texel_cartridge::program_needed`.
pub fn program_needed(kind: Kind, rom: &[u8]) -> Option<&'static str> {
    match kind {
        Kind::Small(kind) => cartridge::program_needed(kind, rom),
        Kind::N64 => None,
    }
}

/// Whether a file may be what this game saves: why, when it is not.
pub fn check_save(kind: Kind, rom: &[u8], save: &[u8]) -> Result<(), String> {
    match kind {
        Kind::Small(kind) => cartridge::check_save(kind, rom, save),
        Kind::N64 => cartridge::check_save_of(&N64::new(rom, &cartridge::Start::default())?, save),
    }
}
