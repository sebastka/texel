//! A Nintendo 64: its processors run as they are, so each game's own
//! microcode draws and plays, with a start-up of our own in place of the
//! console's.

mod ai;
pub mod away;
pub mod bus;
pub mod cart;
mod clock;
pub mod codes;
pub mod console;
pub mod cpu;
pub mod games;
pub mod jit;
pub mod map;
mod mi;
pub mod pak;
pub mod pif;
pub mod ram;
pub mod rdp;
pub mod rsp;
pub mod scan;
mod state;
mod system;
mod transfer;
pub mod vi;

pub use pif::{Device, Held, button};
pub use scan::Picture;
pub use system::{Options, System};

pub const CPU_CLOCK: u32 = 93_750_000;
/// Of the samples given out.
pub const AUDIO_RATE: u32 = 44_100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    NotARom,
    BadState,
    /// Of another game, or with other memory.
    StateMismatch,
    NotAGameBoys,
    BadSave,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotARom => "not a Nintendo 64 game",
            Self::BadState => "a damaged state",
            Self::StateMismatch => "a state of another game",
            Self::NotAGameBoys => "not a Game Boy game",
            Self::BadSave => "not a save of this game",
        })
    }
}

impl std::error::Error for Error {}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Region {
    Ntsc,
    Pal,
    Mpal,
}

impl Region {
    /// By the letter of a cartridge's country.
    pub fn from_country(c: u8) -> Self {
        match c {
            b'D' | b'F' | b'H' | b'I' | b'L' | b'P' | b'S' | b'U' | b'W' | b'X' | b'Y' | b'Z' => Self::Pal,
            b'B' => Self::Mpal,
            _ => Self::Ntsc,
        }
    }

    pub fn video_clock(self) -> u32 {
        match self {
            Self::Ntsc => 48_681_812,
            Self::Pal => 49_656_530,
            Self::Mpal => 48_628_316,
        }
    }
}

/// Serde for the large buffers (bytes, in one piece).
pub(crate) mod big {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(v: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_bytes(v)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Box<[u8]>, D::Error> {
        <&[u8]>::deserialize(d).map(Into::into)
    }
}

/// The same, for what is not fixed in size.
pub(crate) mod big_vec {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(v: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_bytes(v)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        <&[u8]>::deserialize(d).map(<[u8]>::to_vec)
    }
}
