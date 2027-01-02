//! The BIOS images of the consoles without an emulator, by SHA-1: their
//! version, date and region, which their content does not say plainly.
//! From MAME's ROM lists (Saturn, Dreamcast) and Redump's BIOS DAT
//! (GameCube, whose DAT vouches for them).

use crate::platform::Platform;

pub struct KnownBios {
    pub sha1: &'static str,
    pub version: &'static str,
    pub date: Option<&'static str>,
    /// "NTSC": American and Japanese; "Overseas": American and European.
    pub region: &'static str,
    pub model: &'static str,
}

/// The size of a console's BIOS image; none: it has no such image.
pub fn size(platform: Platform) -> Option<u64> {
    match platform {
        Platform::GameCube | Platform::Dreamcast => Some(2 << 20),
        Platform::Saturn => Some(512 << 10),
        Platform::Gba => Some(16 << 10),
        _ => None,
    }
}

/// The Game Boy Advance's BIOS: every console has the same.
pub const ADVANCE: &str = "300c20df6731a33952ded8c436f7f186d25d3492";

/// The size of the GameCube's disc drive's firmware.
pub const GAMECUBE_DRIVE_SIZE: u64 = 128 << 10;

/// The GameCube's disc drive's firmware: (version, date), as Redump tells
/// them, for an image of `GAMECUBE_DRIVE_SIZE`. `None` for anything else:
/// it is told by the name the drive answers with.
pub fn gamecube_drive(rom: &[u8], sha1: &str) -> Option<(&'static str, Option<&'static str>)> {
    if rom.len() as u64 != GAMECUBE_DRIVE_SIZE || !rom[0x802..].starts_with(b"MATSHITA DVD") {
        return None;
    }
    Some(match sha1 {
        "27872c201e87b06a19bf85d36c796ef383f8d52d" => ("D2 B", Some("2001-06-08")),
        "ae7233cae8f94749796e0b740d6021e3b00a8926" => ("D3", Some("2001-08-31")),
        "691e46213d8428befdf568157e670b971ab94e1d" => ("D2 C", Some("2002-04-02")),
        "2faaf92bcaffe675f54f7249d30f3791507e22ab" => ("D2 D", Some("2002-08-23")),
        // Of the consoles for developers, whose discs are another kind.
        "ed00b63e9f56b295ebe08b4fa0e5ca83814cb31e" => ("RD2 A", Some("2001-06-08")),
        _ => ("unknown", None),
    })
}

pub fn find(platform: Platform, sha1: &str) -> Option<&'static KnownBios> {
    list(platform).iter().find(|b| b.sha1 == sha1)
}

/// Whether MAME's lists vouch for an image (the GameCube's: Redump's).
pub fn listed_by_mame(sha1: &str) -> Option<&'static KnownBios> {
    [Platform::Saturn, Platform::Dreamcast]
        .into_iter()
        .find_map(|p| find(p, sha1))
}

const fn known(
    sha1: &'static str,
    version: &'static str,
    date: Option<&'static str>,
    region: &'static str,
    model: &'static str,
) -> KnownBios {
    KnownBios {
        sha1,
        version,
        date,
        region,
        model,
    }
}

fn list(platform: Platform) -> &'static [KnownBios] {
    match platform {
        Platform::Saturn => SATURN,
        Platform::Dreamcast => DREAMCAST,
        Platform::GameCube => GAMECUBE,
        _ => &[],
    }
}

const SATURN: &[KnownBios] = &[
    known(
        "2b8cb4f87580683eb4d760e4ed210813d667f0a2",
        "1.00",
        Some("1994-09-21"),
        "NTSC-J",
        "Sega Saturn (Japan)",
    ),
    known(
        "7b23b53d62de0f29a23e423d0fe751dfb469c2fa",
        "1.003",
        Some("1994-10-12"),
        "NTSC-J",
        "Sega Saturn (Japan)",
    ),
    known(
        "df94c5b4d47eb3cc404d88b33a8fda237eaf4720",
        "1.01",
        Some("1994-12-28"),
        "NTSC-J",
        "Sega Saturn (Japan)",
    ),
    known(
        "3bb41feb82838ab9a35601ac666de5aacfd17a58",
        "1.00a",
        Some("1994-11-15"),
        "Overseas",
        "Sega Saturn (America, Europe)",
    ),
    known(
        "faa8ea183a6d7bbe5d4e03bb1332519800d3fbc3",
        "1.01a",
        Some("1994-11-15"),
        "Overseas",
        "Sega Saturn (America, Europe)",
    ),
    known(
        "49d8493008fa715ca0c94d99817a5439d6f2c796",
        "1.01",
        Some("1995-01-30"),
        "NTSC-J",
        "Hitachi Hi-Saturn",
    ),
    known(
        "8a22710e09ce75f39625894366cafe503ed1942d",
        "1.02",
        Some("1995-05-19"),
        "NTSC-J",
        "Hitachi Hi-Saturn",
    ),
];

const DREAMCAST: &[KnownBios] = &[
    known(
        "1ea132c0fbbf07ef76789eadc07908045c089bd6",
        "1.004",
        None,
        "NTSC-J",
        "Dreamcast (Japan, first consoles)",
    ),
    known(
        "1ede8d5be49116a4c6f3fe0961175469537a0434",
        "1.01c",
        None,
        "any",
        "Dreamcast",
    ),
    known(
        "8951d1bb219ab2ff8583033d2119c899cc81f18c",
        "1.01d",
        None,
        "any",
        "Dreamcast",
    ),
    known(
        "ba8bbb90fdb29525f24f17055dc2c7b2d7674437",
        "1.022",
        None,
        "any",
        "Dreamcast (last consoles)",
    ),
];

const GAMECUBE: &[KnownBios] = &[
    known(
        "a1837968288253ed541f2b11440b68f5a9b33875",
        "1.0",
        None,
        "NTSC",
        "DOL-001",
    ),
    known(
        "239eacd86527ff9a75aeb7282da65797baeef010",
        "1.1",
        None,
        "NTSC",
        "DOL-001",
    ),
    known(
        "96f69a21645de73a5ba61e57951ef303d55788c5",
        "1.2",
        None,
        "NTSC",
        "DOL-001",
    ),
    known(
        "ef9194ab4804aa0aa8540d846caf291b28331165",
        "1.2",
        None,
        "NTSC",
        "DOL-101",
    ),
    known(
        "f27c63e5394e2fd1606f70df004c4fc2d6027700",
        "1.0",
        None,
        "PAL",
        "DOL-001",
    ),
    known(
        "80b8744ff5e43585392f55546bd03a673d11ef5f",
        "1.2",
        None,
        "PAL",
        "DOL-101",
    ),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_is_listed_once() {
        let mut seen = std::collections::HashSet::new();
        for b in Platform::ALL.into_iter().flat_map(list) {
            assert!(b.sha1.len() == 40 && b.sha1.bytes().all(|c| c.is_ascii_hexdigit()));
            assert!(seen.insert(b.sha1), "{}", b.sha1);
        }
    }
}
