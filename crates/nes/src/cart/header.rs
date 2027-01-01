//! What a ROM file says of itself: the sixteen bytes dumpers put before the
//! ROMs (iNES, or its second version, NES 2.0).

use crate::{Error, Region};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mirroring {
    /// The two screens side by side repeat below, or the other way round.
    Horizontal,
    Vertical,
    /// The cartridge has the memory for four.
    Four,
}

/// What a cartridge says of itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    /// The board, by the number emulators know it by, and its variant.
    pub mapper: u16,
    pub submapper: u8,
    /// Bytes of each memory. `saved`: kept by a battery (or an EEPROM).
    pub prg_rom: usize,
    pub chr_rom: usize,
    pub ram: usize,
    pub saved: usize,
    pub chr_ram: usize,
    pub chr_saved: usize,
    pub battery: bool,
    pub mirroring: Mirroring,
    /// The bit that means something else from one board to another.
    pub alternative: bool,
    /// The bit that says the screens are side by side.
    pub side: bool,
    /// Where it was sold, when the file says.
    pub region: Option<Region>,
    /// The second version of the format, which says more.
    pub nes2: bool,
    /// What is expected in the controllers' ports (NES 2.0's number).
    pub expansion: u8,
    /// Bytes before the ROMs.
    pub(crate) start: usize,
}

fn rom_size(low: u8, high: u8, unit: usize) -> usize {
    if high == 0xF {
        return 1usize
            .checked_shl(u32::from(low >> 2))
            .and_then(|n| n.checked_mul(usize::from(low & 3) * 2 + 1))
            .unwrap_or(usize::MAX);
    }
    (usize::from(high) << 8 | usize::from(low)) * unit
}

fn ram_size(shift: u8) -> usize {
    if shift == 0 { 0 } else { 64 << shift }
}

impl Header {
    pub fn read(file: &[u8]) -> Result<Self, Error> {
        let Some(h) = file.first_chunk::<16>().filter(|h| h.starts_with(b"NES\x1A")) else {
            return Err(Error::NotARom);
        };
        let nes2 = h[7] & 0x0C == 8;
        let battery = h[6] & 2 != 0;
        // (Old tools wrote their name over the end of the header.)
        let dirty = !nes2 && h[12..].iter().any(|v| *v != 0);
        let mut mapper = u16::from(h[6] >> 4) | if dirty { 0 } else { u16::from(h[7] & 0xF0) };
        let mut header = Self {
            mapper: 0,
            submapper: 0,
            prg_rom: rom_size(h[4], if nes2 { h[9] & 0xF } else { 0 }, 0x4000),
            chr_rom: rom_size(h[5], if nes2 { h[9] >> 4 } else { 0 }, 0x2000),
            ram: 0,
            saved: 0,
            chr_ram: 0,
            chr_saved: 0,
            battery,
            mirroring: match h[6] & 9 {
                0 => Mirroring::Horizontal,
                1 => Mirroring::Vertical,
                _ => Mirroring::Four,
            },
            alternative: h[6] & 8 != 0,
            side: h[6] & 1 != 0,
            region: None,
            nes2,
            expansion: 0,
            start: if h[6] & 4 != 0 { 16 + 512 } else { 16 },
        };
        if nes2 {
            mapper |= u16::from(h[8] & 0xF) << 8;
            header.submapper = h[8] >> 4;
            (header.ram, header.saved) = (ram_size(h[10] & 0xF), ram_size(h[10] >> 4));
            (header.chr_ram, header.chr_saved) = (ram_size(h[11] & 0xF), ram_size(h[11] >> 4));
            header.region = match h[12] & 3 {
                0 => Some(Region::Ntsc),
                1 => Some(Region::Pal),
                3 => Some(Region::Dendy),
                _ => None,
            };
            header.expansion = h[15] & 0x3F;
        } else {
            // It does not say: what most boards have.
            if battery {
                header.saved = 0x2000;
            } else {
                header.ram = 0x2000;
            }
            if mapper == 5 || mapper == 1 {
                header.ram = 0x8000 - header.saved;
            }
            if header.chr_rom == 0 {
                header.chr_ram = if mapper == 13 { 0x4000 } else { 0x2000 };
            }
            if !dirty && h[9] & 1 != 0 {
                header.region = Some(Region::Pal);
            }
        }
        header.mapper = mapper;
        // (One screen of two there, not four.)
        if mapper == 218 || mapper == 30 && !header.side {
            header.mirroring = Mirroring::Horizontal;
        }
        let size = header
            .start
            .checked_add(header.prg_rom)
            .and_then(|n| n.checked_add(header.chr_rom));
        // (Much larger than any cartridge: a damaged header.)
        if header.prg_rom == 0 || size.is_none_or(|n| n > 0x1000_0000) {
            return Err(Error::NotARom);
        }
        Ok(header)
    }
}
