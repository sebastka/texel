//! Settings: the application's, and each game's.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use texel_player::pads;

/// What is kept of the settings: a file by itself, readable.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// Directories of games, and of BIOSes.
    pub games: Vec<PathBuf>,
    pub bioses: Vec<PathBuf>,
    /// Names, covers, codes and the open-source BIOSes come from the
    /// internet.
    pub online: bool,
    /// The games as covers, not as a table.
    pub covers: bool,
    pub volume: f32,
    pub smooth: bool,
    /// The PlayStation's resolution, times its own.
    pub scale: u8,
    /// The PlayStation's polygons without its rounding.
    pub precise: bool,
    /// Games start in full screen.
    pub full_screen: bool,
    /// Pause when the window is no longer the active one.
    pub pause_in_background: bool,
    /// The mouse is the right stick, and how fast it goes.
    pub mouse: bool,
    pub mouse_speed: f32,
    /// Buttons moved, by kind of controller (`pads::Mapping`).
    pub mappings: BTreeMap<String, Vec<u8>>,
    /// The colours of a console's games, by its id (`consoles`).
    pub colours: BTreeMap<String, String>,
    /// Game Boy Advances start with their own BIOS, where there is one.
    pub advance_bios: bool,
    /// Games' own settings, by `Entry::key`.
    pub own: BTreeMap<String, GameSettings>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            games: Vec::new(),
            bioses: Vec::new(),
            online: true,
            covers: false,
            volume: 1.0,
            smooth: true,
            scale: 3,
            precise: true,
            full_screen: false,
            pause_in_background: true,
            mouse: false,
            mouse_speed: 1.0,
            mappings: BTreeMap::new(),
            colours: BTreeMap::new(),
            advance_bios: false,
            own: BTreeMap::new(),
        }
    }
}

/// A game's own settings (None: the usual).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GameSettings {
    /// The BIOS it is played with (`BiosEntry::id`).
    pub bios: Option<String>,
    /// The memory cards in its slots, by name; an empty name: none.
    pub cards: Option<[String; 2]>,
    /// The picture's shape: "4:3", "16:9" or "fill".
    pub shape: Option<String>,
    /// The PlayStation's 3D games drawn for 16:9.
    pub widescreen: bool,
    /// The codes typed for it (cartridges).
    pub codes: Vec<crate::Typed>,
    /// The light gun is plugged in (the consoles that take one).
    pub gun: bool,
    /// What is in a controller's place, for a Super Nintendo's: "mouse",
    /// "scope", "justifier" or "none"; else, what the game is made for.
    pub pointer: Option<String>,
    /// What is plugged in each controller of a Nintendo 64: "memory",
    /// "rumble" or "none"; else, what the game uses.
    pub paks: Option<[String; 4]>,
    /// When it was last played (Unix seconds).
    pub played: Option<u64>,
}

const FILE: &str = "settings.json";

impl Settings {
    pub(crate) fn load(dir: &Path) -> Self {
        let path = dir.join(FILE);
        let Ok(text) = std::fs::read(&path) else {
            return Self::default();
        };
        match serde_json::from_slice::<Self>(&text) {
            Ok(s) => {
                s.controllers();
                s
            }
            Err(e) => {
                // Kept aside, not written over.
                tracing::warn!(error = %e, file = %path.display(), "unreadable settings, set aside");
                let _ = std::fs::rename(&path, path.with_extension("damaged.json"));
                Self::default()
            }
        }
    }

    pub(crate) fn save(&self, dir: &Path) -> anyhow::Result<()> {
        let mut text = serde_json::to_vec_pretty(self)?;
        text.push(b'\n');
        crate::write(&dir.join(FILE), &text)?;
        Ok(())
    }

    /// Tells the player which controllers play, and how.
    pub(crate) fn controllers(&self) {
        for (kind, m) in &self.mappings {
            pads::map(kind, m.as_slice().try_into().ok());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_are_kept_and_damaged_ones_set_aside() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(Settings::load(dir.path()), Settings::default());
        let mut s = Settings {
            volume: 0.5,
            ..Settings::default()
        };
        s.own.entry("SLES-1".into()).or_default().shape = Some("16:9".into());
        s.save(dir.path()).unwrap();
        assert_eq!(Settings::load(dir.path()), s);
        // Settings added since, or gone: the rest is read.
        std::fs::write(dir.path().join(FILE), br#"{"volume": 0.25, "gone": 1}"#).unwrap();
        assert!((Settings::load(dir.path()).volume - 0.25).abs() < 1e-6);
        std::fs::write(dir.path().join(FILE), b"{").unwrap();
        assert_eq!(Settings::load(dir.path()), Settings::default());
        assert!(dir.path().join("settings.damaged.json").is_file());
    }
}
