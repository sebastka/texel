//! What the discs of the consoles without an emulator say of themselves:
//! their product number and title, from their headers.

use texel_disc::{DATA_SECTOR_SIZE, Disc, FileReader, IsoError, find_file};

/// A disc's product number and title, those it has.
#[derive(Debug, PartialEq, Eq)]
pub struct Label {
    pub serial: Option<String>,
    pub title: Option<String>,
}

/// Bytes of a file to read for `gamecube`.
pub const GAMECUBE_START: usize = 0x58 + 0x80;

fn text(bytes: &[u8]) -> Option<String> {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let text: String = String::from_utf8_lossy(&bytes[..end])
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    (!text.is_empty() && !text.contains(char::REPLACEMENT_CHARACTER)).then_some(text)
}

/// The start of a Sega disc's data: the console's name (16 bytes), and
/// further on the product number and the title.
fn sega(sector: &[u8], magic: &[u8; 16], number: usize, title: std::ops::Range<usize>) -> Option<Label> {
    sector.starts_with(magic).then(|| Label {
        serial: text(&sector[number..number + 10]),
        title: text(&sector[title]),
    })
}

/// A Saturn disc's first sector ("SEGA SEGASATURN").
pub fn saturn(sector: &[u8; DATA_SECTOR_SIZE]) -> Option<Label> {
    sega(sector, b"SEGA SEGASATURN ", 0x20, 0x60..0xd0)
}

/// The first sector of a Dreamcast disc's high-density area ("SEGA
/// SEGAKATANA").
pub fn dreamcast(sector: &[u8; DATA_SECTOR_SIZE]) -> Option<Label> {
    sega(sector, b"SEGA SEGAKATANA ", 0x40, 0x80..0x100)
}

/// The start of a GameCube image: the disc's header, which RVZ and WIA
/// files keep as it is, after their own.
pub fn gamecube(start: &[u8]) -> Option<Label> {
    let converted = start.starts_with(b"RVZ\x01") || start.starts_with(b"WIA\x01");
    let header = start.get(if converted { 0x58 } else { 0 }..)?;
    if header.get(0x1c..0x20)? != [0xc2, 0x33, 0x9f, 0x3d] {
        return None;
    }
    Some(Label {
        serial: text(&header[..6]).filter(|s| s.len() == 6),
        title: text(header.get(0x20..0x80)?),
    })
}

/// A PSP disc: `PSP_GAME/PARAM.SFO` has its number and title.
pub fn psp<R: FileReader>(disc: &mut Disc<R>) -> Result<Label, IsoError> {
    let (lba, size) = find_file(disc, "PSP_GAME/PARAM.SFO")?;
    let size = (size as usize).min(64 * 1024);
    let mut data = Vec::with_capacity(size);
    let mut sector = [0u8; DATA_SECTOR_SIZE];
    for i in 0..size.div_ceil(DATA_SECTOR_SIZE) {
        disc.read_data(lba + i as u32, &mut sector)?;
        data.extend_from_slice(&sector);
    }
    data.truncate(size);
    Ok(Label {
        // "UCES00044", written "UCES-00044" on its case.
        serial: sfo(&data, "DISC_ID").map(|id| match id.split_at_checked(4) {
            Some((letters, digits)) if !digits.is_empty() => format!("{letters}-{digits}"),
            _ => id,
        }),
        title: sfo(&data, "TITLE"),
    })
}

/// A text of a PARAM.SFO: a table of keys, and one of values.
fn sfo(data: &[u8], key: &str) -> Option<String> {
    let u32_at = |at: usize| Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?) as usize);
    let u16_at = |at: usize| Some(usize::from(u16::from_le_bytes(data.get(at..at + 2)?.try_into().ok()?)));
    if data.get(..4)? != b"\0PSF" {
        return None;
    }
    let (keys, values, count) = (u32_at(8)?, u32_at(12)?, u32_at(16)?);
    (0..count.min(256)).find_map(|i| {
        let entry = 20 + i * 16;
        let name = data.get(keys + u16_at(entry)?..)?;
        let name = &name[..name.iter().position(|&b| b == 0)?];
        if name != key.as_bytes() {
            return None;
        }
        let at = values + u32_at(entry + 12)?;
        text(data.get(at..at + u32_at(entry + 4)?)?)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sega_headers() {
        let mut s = [b' '; DATA_SECTOR_SIZE];
        s[..16].copy_from_slice(b"SEGA SEGASATURN ");
        s[0x20..0x2a].copy_from_slice(b"MK-8100550");
        s[0x60..0x6e].copy_from_slice(b"VIRTUA FIGHTER");
        let label = saturn(&s).unwrap();
        assert_eq!(label.serial.as_deref(), Some("MK-8100550"));
        assert_eq!(label.title.as_deref(), Some("VIRTUA FIGHTER"));
        assert_eq!(dreamcast(&s), None);
    }

    #[test]
    fn gamecube_images_plain_and_converted() {
        let mut header = vec![0u8; 0x80];
        header[..6].copy_from_slice(b"GZLP01");
        header[0x1c..0x20].copy_from_slice(&[0xc2, 0x33, 0x9f, 0x3d]);
        header[0x20..0x25].copy_from_slice(b"ZELDA");
        let mut rvz = b"RVZ\x01".to_vec();
        rvz.resize(0x58, 0);
        rvz.extend(&header);
        for image in [&header, &rvz] {
            let label = gamecube(image).unwrap();
            assert_eq!(label.serial.as_deref(), Some("GZLP01"));
            assert_eq!(label.title.as_deref(), Some("ZELDA"));
        }
        assert_eq!(gamecube(&[0; 0x100]), None);
        assert_eq!(gamecube(b"RVZ\x01"), None);
    }

    #[test]
    fn param_sfo() {
        let mut d = b"\0PSF\x01\x01\0\0".to_vec();
        for v in [52u32, 68, 2] {
            d.extend(v.to_le_bytes());
        }
        for (key, len, at) in [(0u16, 10u32, 0u32), (8, 7, 12)] {
            d.extend(key.to_le_bytes());
            d.extend(0x0204u16.to_le_bytes());
            d.extend(len.to_le_bytes());
            d.extend(12u32.to_le_bytes());
            d.extend(at.to_le_bytes());
        }
        d.extend(b"DISC_ID\0TITLE\0\0\0");
        d.extend(b"UCES00044\0\0\0Daxter\0");
        assert_eq!(sfo(&d, "DISC_ID").as_deref(), Some("UCES00044"));
        assert_eq!(sfo(&d, "TITLE").as_deref(), Some("Daxter"));
        assert_eq!(sfo(&d, "NONE"), None);
        // Cut short: nothing, and no panic.
        for n in 0..d.len() {
            let _ = sfo(&d[..n], "TITLE");
        }
    }
}
