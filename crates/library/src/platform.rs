//! The consoles a library holds games and BIOSes of: those Texel emulates
//! (`Console`), and those it only lists.

use serde::{Deserialize, Serialize};

use crate::scan::Console;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    #[default]
    Ps1,
    Ps2,
    Psp,
    Nes,
    Gb,
    Snes,
    N64,
    Gbc,
    Gba,
    GameCube,
    Sg1000,
    MasterSystem,
    MegaDrive,
    Saturn,
    Dreamcast,
}

impl From<Console> for Platform {
    fn from(c: Console) -> Self {
        match c {
            Console::Ps1 => Self::Ps1,
            Console::Ps2 => Self::Ps2,
        }
    }
}

impl PartialEq<Console> for Platform {
    fn eq(&self, other: &Console) -> bool {
        self.console() == Some(*other)
    }
}

impl Platform {
    pub const ALL: [Self; 15] = [
        Self::Ps1,
        Self::Ps2,
        Self::Psp,
        Self::Nes,
        Self::Gb,
        Self::Snes,
        Self::N64,
        Self::Gbc,
        Self::Gba,
        Self::GameCube,
        Self::Sg1000,
        Self::MasterSystem,
        Self::MegaDrive,
        Self::Saturn,
        Self::Dreamcast,
    ];

    /// The consoles Texel emulates.
    pub const EMULATED: [Self; 2] = [Self::Ps1, Self::Ps2];

    /// Whether its games are cartridges: a ROM each (see `cartridge`), not
    /// a disc's image.
    pub fn is_cartridge(self) -> bool {
        matches!(
            self,
            Self::Nes
                | Self::Gb
                | Self::Snes
                | Self::N64
                | Self::Gbc
                | Self::Gba
                | Self::Sg1000
                | Self::MasterSystem
                | Self::MegaDrive
        )
    }

    /// The emulated console it is, if it is one: what may be played.
    pub fn console(self) -> Option<Console> {
        match self {
            Self::Ps1 => Some(Console::Ps1),
            Self::Ps2 => Some(Console::Ps2),
            _ => None,
        }
    }

    /// Its name in addresses, settings and caches (as serialised).
    pub fn key(self) -> &'static str {
        match self {
            Self::Ps1 => "ps1",
            Self::Ps2 => "ps2",
            Self::Psp => "psp",
            Self::Nes => "nes",
            Self::Gb => "gb",
            Self::Snes => "snes",
            Self::N64 => "n64",
            Self::Gbc => "gbc",
            Self::Gba => "gba",
            Self::GameCube => "gamecube",
            Self::Sg1000 => "sg1000",
            Self::MasterSystem => "mastersystem",
            Self::MegaDrive => "megadrive",
            Self::Saturn => "saturn",
            Self::Dreamcast => "dreamcast",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Ps1 => "PlayStation",
            Self::Ps2 => "PlayStation 2",
            Self::Psp => "PlayStation Portable",
            Self::Nes => "NES",
            Self::Gb => "Game Boy",
            Self::Snes => "Super Nintendo",
            Self::N64 => "Nintendo 64",
            Self::Gbc => "Game Boy Color",
            Self::Gba => "Game Boy Advance",
            Self::GameCube => "GameCube",
            Self::Sg1000 => "SG-1000",
            Self::MasterSystem => "Master System",
            Self::MegaDrive => "Mega Drive",
            Self::Saturn => "Saturn",
            Self::Dreamcast => "Dreamcast",
        }
    }

    /// What the library paths of this console start with: PS1 paths keep
    /// the bare `games/...` and `bios/...` of the single-console library,
    /// so that game ids and hashes stay the same.
    pub(crate) fn prefix(self) -> String {
        match self {
            Self::Ps1 => String::new(),
            other => format!("{}/", other.key()),
        }
    }

    /// Whether a file of this extension (lower case) may be a game's image
    /// by itself. CUE sheets, CHDs, PBPs and zips are looked at apart.
    pub(crate) fn is_image(self, extension: &str) -> bool {
        match self {
            Self::Ps1 => matches!(extension, "iso" | "bin" | "img" | "exe"),
            Self::Ps2 | Self::Saturn | Self::Dreamcast => matches!(extension, "iso" | "bin" | "img"),
            Self::Psp => extension == "iso",
            Self::GameCube => matches!(extension, "iso" | "gcm" | "rvz" | "wia"),
            // (With its header: without it, `.unh`, nothing says what the
            // cartridge was made of.)
            Self::Nes => extension == "nes",
            Self::Gb => extension == "gb",
            Self::Gbc => extension == "gbc",
            Self::Gba => extension == "gba",
            Self::Snes => matches!(extension, "sfc" | "smc"),
            Self::N64 => matches!(extension, "z64" | "n64" | "v64"),
            // (`sc`: the SC-3000, the same as a computer; `sf`: its disks.)
            Self::Sg1000 => matches!(extension, "sg" | "sc" | "sf"),
            Self::MasterSystem => extension == "sms",
            Self::MegaDrive => matches!(extension, "md" | "gen"),
        }
    }

    /// How a serial is looked up: as it is for the PlayStations, whose discs
    /// and catalogues write them alike. The others differ in punctuation
    /// ("MK-8101450" on the disc, "MK81014-50" in the catalogue), and a
    /// GameCube disc has only the code inside it ("GZLP01" for
    /// "DL-DOL-GZLP-EUR").
    pub(crate) fn serial_key(self, serial: &str) -> String {
        let serial = serial.to_ascii_uppercase();
        if self.console().is_some() {
            return serial;
        }
        let plain: String = serial.chars().filter(char::is_ascii_alphanumeric).collect();
        if self == Self::GameCube {
            let code = plain.strip_prefix("DLDOL").unwrap_or(&plain);
            return code.chars().take(4).collect();
        }
        plain
    }

    /// The keys a catalogue's serial is found by. Some Sega discs leave out
    /// the region at the number's end: "MK-81207" for "MK81207-50".
    pub(crate) fn catalogue_keys(self, serial: &str) -> Vec<String> {
        let mut keys = vec![self.serial_key(serial)];
        if matches!(self, Self::Saturn | Self::Dreamcast)
            && let Some((number, region)) = serial.trim().rsplit_once('-')
            && region.len() == 2
            && region.bytes().all(|b| b.is_ascii_digit())
        {
            keys.push(self.serial_key(number));
        }
        keys
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_as_serialised() {
        for p in Platform::ALL {
            assert_eq!(serde_json::to_string(&p).unwrap(), format!("\"{}\"", p.key()));
        }
    }

    #[test]
    fn a_number_without_its_region() {
        assert_eq!(Platform::Saturn.catalogue_keys("MK81207-50"), ["MK8120750", "MK81207"]);
        assert_eq!(Platform::Saturn.catalogue_keys("T-4305G"), ["T4305G"]);
        assert_eq!(Platform::Ps1.catalogue_keys("SLES-00049"), ["SLES-00049"]);
    }

    #[test]
    fn serials_match_across_spellings() {
        for (p, disc, catalogue) in [
            (Platform::Saturn, "MK-8101450", "MK81014-50"),
            (Platform::Dreamcast, "MK-5105950", "MK-51059-50"),
            (Platform::Psp, "UCKS-45025", "UCKS 45025"),
            (Platform::GameCube, "GZLP01", "DL-DOL-GZLP-EUR"),
            (Platform::Ps1, "sles-00049", "SLES-00049"),
        ] {
            assert_eq!(p.serial_key(disc), p.serial_key(catalogue));
        }
        assert_ne!(
            Platform::GameCube.serial_key("PZLP01"),
            Platform::GameCube.serial_key("DL-DOL-GZLP-EUR")
        );
    }
}
