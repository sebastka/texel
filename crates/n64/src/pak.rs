//! What goes in a controller: a Controller Pak to keep games in, a Rumble
//! Pak, a Transfer Pak with a Game Boy's cartridge.

use serde::{Deserialize, Serialize};

pub const PAK_SIZE: usize = 0x8000;

#[derive(Clone, Default, Serialize, Deserialize)]
#[allow(clippy::large_enum_variant)]
pub enum Pak {
    #[default]
    None,
    Memory {
        #[serde(with = "crate::big")]
        data: Box<[u8]>,
        /// Since last asked (not in a state: see `Cart::written`).
        #[serde(skip)]
        written: bool,
        /// Ever.
        used: bool,
    },
    Rumble {
        on: bool,
    },
    Transfer(Box<crate::transfer::Transfer>),
}

/// The check a controller makes of 32 bytes.
pub fn data_crc(data: &[u8; 32]) -> u8 {
    let mut crc = 0u8;
    // (And eight bits of nothing.)
    for byte in data.iter().chain(&[0]) {
        for bit in (0..8).rev() {
            let out = if crc & 0x80 != 0 { 0x85 } else { 0 };
            crc <<= 1;
            if (byte >> bit) & 1 != 0 {
                crc |= 1;
            }
            crc ^= out;
        }
    }
    crc
}

impl Pak {
    /// A new one, as games make them: with the blocks that say so.
    pub fn memory() -> Self {
        Self::Memory {
            data: formatted().into(),
            written: false,
            used: false,
        }
    }

    pub fn is_whole(&self) -> bool {
        !matches!(self, Self::Memory { data, .. } if data.len() != PAK_SIZE)
    }

    pub fn read(&mut self, at: u16) -> [u8; 32] {
        match self {
            Self::None => [0; 32],
            Self::Memory { data, .. } => data
                .get(usize::from(at)..usize::from(at) + 32)
                .and_then(|b| b.try_into().ok())
                .unwrap_or([0; 32]),
            // (What it answers where games look for it.)
            Self::Rumble { .. } => [if at & 0xF000 == 0x8000 { 0x80 } else { 0 }; 32],
            Self::Transfer(t) => t.read(at),
        }
    }

    pub fn write(&mut self, at: u16, v: &[u8; 32]) {
        match self {
            Self::None => {}
            Self::Memory { data, written, used } => {
                if let Some(to) = data.get_mut(usize::from(at)..usize::from(at) + 32) {
                    to.copy_from_slice(v);
                    *written = true;
                    *used = true;
                }
            }
            Self::Rumble { on } => {
                if at & 0xF000 == 0xC000 {
                    *on = v[31] & 1 != 0;
                }
            }
            Self::Transfer(t) => t.write(at, v),
        }
    }
}

/// An empty Controller Pak: who it is in four places, its index of pages
/// twice, and no notes.
pub fn formatted() -> Vec<u8> {
    let mut data = vec![0; PAK_SIZE];
    // (Any serial number, and one bank.)
    let mut id = [0u8; 32];
    id[..24].copy_from_slice(b"TEXEL PAK\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0");
    id[25] = 1;
    id[26] = 1;
    let sum = id[..28]
        .as_chunks::<2>()
        .0
        .iter()
        .fold(0u16, |sum, b| sum.wrapping_add(u16::from_be_bytes(*b)));
    id[28..30].copy_from_slice(&sum.to_be_bytes());
    id[30..].copy_from_slice(&0xFFF2u16.wrapping_sub(sum).to_be_bytes());
    for at in [0x20, 0x60, 0x80, 0xC0] {
        data[at..at + 32].copy_from_slice(&id);
    }
    // The index: pages 5 on are free (3).
    for page in [0x100, 0x200] {
        for k in 5..128 {
            data[page + 2 * k + 1] = 3;
        }
        let sum = data[page + 10..page + 256].iter().fold(0u8, |s, b| s.wrapping_add(*b));
        data[page + 1] = sum;
    }
    data
}
