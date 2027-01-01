//! Memory cards and save states, as files: a card's image is what other
//! emulators read too (`.mcd`, `.ps2`), a state is what the web app keeps.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use anyhow::{Context, bail, ensure};
use serde::Serialize;
use texel_library::scan::Console;

use crate::server::{self, CardChange, PREFIX};
use crate::{App, Entry, SLOTS};

/// A memory card, and what is on it.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Card {
    /// What designates it: its name, or `server:` and its number there.
    pub id: String,
    pub name: String,
    pub console: Console,
    /// Unix seconds.
    pub changed: u64,
    #[serde(flatten)]
    pub info: Option<texel_cards::CardInfo>,
    /// Why it cannot be read.
    pub error: Option<String>,
}

/// A slot for a save state.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StateSlot {
    pub slot: u8,
    /// Unix seconds; None: empty.
    pub saved: Option<u64>,
    pub picture: Option<PathBuf>,
    /// The BIOS it was saved with, which it needs.
    pub bios: Option<String>,
}

pub(crate) const FIRST_CARD: &str = "Memory card";

fn sub(console: Console) -> &'static str {
    match console {
        Console::Ps1 => "ps1",
        Console::Ps2 => "ps2",
    }
}

fn extension(console: Console) -> &'static str {
    match console {
        Console::Ps1 => "mcd",
        Console::Ps2 => "ps2",
    }
}

pub(crate) fn changed(path: &Path) -> Option<u64> {
    let t = std::fs::metadata(path).ok()?.modified().ok()?;
    Some(t.duration_since(UNIX_EPOCH).ok()?.as_secs())
}

/// A name that can be a file's, on any system.
fn check_name(name: &str) -> anyhow::Result<&str> {
    let name = name.trim();
    ensure!(!name.is_empty(), "a card needs a name");
    ensure!(name.chars().count() <= 60, "that name is too long");
    ensure!(
        !name.starts_with('.') && !name.contains(|c: char| c.is_control() || "/\\:*?\"<>|".contains(c)),
        "a card's name cannot have / \\ : * ? \" < > | nor start with a dot"
    );
    Ok(name)
}

impl App {
    fn card_path(&self, console: Console, name: &str) -> anyhow::Result<PathBuf> {
        let name = check_name(name)?;
        let dir = self.places.data.join("cards").join(sub(console));
        Ok(dir.join(format!("{name}.{}", extension(console))))
    }

    /// The first start's cards: one a console.
    pub(crate) fn first_cards(&self) -> anyhow::Result<()> {
        for console in [Console::Ps1, Console::Ps2] {
            if !self.places.data.join("cards").join(sub(console)).is_dir() {
                self.new_card(console, FIRST_CARD)?;
            }
        }
        Ok(())
    }

    /// A console's cards' names, in order.
    pub fn card_names(&self, console: Console) -> Vec<String> {
        let dir = self.places.data.join("cards").join(sub(console));
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == extension(console)))
            .filter_map(|p| Some(p.file_stem()?.to_str()?.to_owned()))
            .collect();
        names.sort_by_key(|n| n.to_lowercase());
        names
    }

    /// A console's cards, and what is on them: those here, then the
    /// server's. Blocking.
    pub fn cards(&self, console: Console) -> Vec<Card> {
        let here = self.card_names(console).into_iter().map(|name| {
            let changed = self.card_path(console, &name).ok().and_then(|p| changed(&p));
            (name.clone(), name, changed.unwrap_or(0))
        });
        let there = self.server_cards(console).unwrap_or_else(|e| {
            tracing::warn!(error = format!("{e:#}"), "listing the server's cards failed");
            Vec::new()
        });
        let there = there
            .into_iter()
            .map(|c| (format!("{PREFIX}{}", c.id), c.name, c.updated_at));
        here.chain(there)
            .map(|(id, name, changed)| {
                let info = self
                    .card(console, &id)
                    .map_err(|e| format!("{e:#}"))
                    .and_then(|image| texel_cards::list(console.into(), &image).map_err(|e| e.to_string()));
                let (info, error) = match info {
                    Ok(i) => (Some(i), None),
                    Err(e) => (None, Some(e)),
                };
                Card {
                    id,
                    changed,
                    name,
                    console,
                    info,
                    error,
                }
            })
            .collect()
    }

    /// The cards a game can be played with: their ids and names. Blocking.
    pub fn card_choices(&self, console: Console) -> Vec<(String, String)> {
        let here = self.card_names(console).into_iter().map(|n| (n.clone(), n));
        let there = self.server_cards(console).unwrap_or_default();
        here.chain(there.into_iter().map(|c| (format!("{PREFIX}{}", c.id), c.name)))
            .collect()
    }

    /// Whether a card has saves of a game: their names start with its
    /// serial, after two letters.
    pub(crate) fn has_saves(&self, e: &Entry, card: &str) -> bool {
        let (Some(serial), Some(console)) = (e.serial.as_deref().filter(|_| !card.is_empty()), e.console.console())
        else {
            return false;
        };
        let image = self.card(console, card).ok();
        let info = image.and_then(|i| texel_cards::list(console.into(), &i).ok());
        info.is_some_and(|i| i.saves.iter().any(|s| s.id.contains(serial)))
    }

    /// A new card on the server.
    pub fn new_server_card(&self, console: Console, name: &str) -> anyhow::Result<()> {
        self.change_server_card(None, &CardChange::New(console, check_name(name)?))
    }

    pub fn new_card(&self, console: Console, name: &str) -> anyhow::Result<()> {
        let path = self.card_path(console, name)?;
        ensure!(!path.exists(), "there is a card named {} already", name.trim());
        crate::write(&path, &texel_cards::blank(console.into()))?;
        Ok(())
    }

    /// Renames a card; the games played with it follow.
    pub fn rename_card(self: &Arc<Self>, console: Console, name: &str, new: &str) -> anyhow::Result<()> {
        if let Some(id) = server::id_of(name) {
            return self.change_server_card(Some(id), &CardChange::Rename(check_name(new)?));
        }
        let (from, to) = (self.card_path(console, name)?, self.card_path(console, new)?);
        if from == to {
            return Ok(());
        }
        ensure!(!to.exists(), "there is a card named {} already", new.trim());
        std::fs::rename(from, to)?;
        let known = self.known();
        let of_console: Vec<String> = known
            .library
            .games
            .iter()
            .filter(|g| g.console == console)
            .filter_map(|g| g.serial.clone().or_else(|| Some(g.id.clone())))
            .collect();
        self.change(|s| {
            for (key, own) in &mut s.own {
                if of_console.contains(key) {
                    for c in own.cards.iter_mut().flatten().filter(|c| *c == name) {
                        new.trim().clone_into(c);
                    }
                }
            }
        });
        Ok(())
    }

    pub fn delete_card(&self, console: Console, name: &str) -> anyhow::Result<()> {
        if let Some(id) = server::id_of(name) {
            return self.change_server_card(Some(id), &CardChange::Delete);
        }
        Ok(std::fs::remove_file(self.card_path(console, name)?)?)
    }

    /// A card's image, for a player.
    pub(crate) fn card(&self, console: Console, name: &str) -> anyhow::Result<Vec<u8>> {
        let image = match server::id_of(name) {
            Some(id) => self.server_card(id),
            None => std::fs::read(self.card_path(console, name)?).map_err(Into::into),
        };
        let image = image.with_context(|| format!("the memory card {name}"))?;
        ensure!(
            image.len() == texel_cards::blank(console.into()).len(),
            "the memory card {name} is not a {} card",
            console.name()
        );
        Ok(image)
    }

    pub(crate) fn save_card(self: &Arc<Self>, console: Console, name: &str, image: &[u8]) -> anyhow::Result<()> {
        if let Some(id) = server::id_of(name) {
            return self.put_server_card(id, image);
        }
        crate::write(&self.card_path(console, name)?, image)?;
        Ok(())
    }

    /// A card's image, in another emulator's file.
    fn read_card(console: Console, file: &Path) -> anyhow::Result<Vec<u8>> {
        // (Not a film's, chosen by mistake.)
        let size = std::fs::metadata(file)?.len();
        ensure!(size <= 64 << 20, "that file is not a memory card");
        let image = std::fs::read(file)?;
        if let Err(e) = texel_cards::list(console.into(), &image)
            && e != texel_cards::CardError::Unformatted
        {
            bail!("{e}");
        }
        Ok(image)
    }

    /// Puts another emulator's file in a card's place.
    pub fn replace_card(self: &Arc<Self>, console: Console, name: &str, file: &Path) -> anyhow::Result<()> {
        self.save_card(console, name, &Self::read_card(console, file)?)
    }

    /// Takes in a card from another emulator's file: its name here.
    pub fn import_card(self: &Arc<Self>, console: Console, file: &Path) -> anyhow::Result<String> {
        let image = Self::read_card(console, file)?;
        let stem = file.file_stem().and_then(|s| s.to_str()).unwrap_or(FIRST_CARD);
        let stem: String = stem.chars().filter(|c| !"/\\:*?\"<>|".contains(*c)).take(50).collect();
        let stem = Some(stem.trim_matches(['.', ' ']))
            .filter(|s| !s.is_empty())
            .unwrap_or(FIRST_CARD);
        let names = self.card_names(console);
        let name = std::iter::once(stem.to_owned())
            .chain((2..).map(|n| format!("{stem} {n}")))
            .find(|n| !names.contains(n))
            .context("no free name")?;
        self.save_card(console, &name, &image)?;
        Ok(name)
    }

    pub fn export_card(&self, console: Console, name: &str, to: &Path) -> anyhow::Result<()> {
        crate::write(to, &self.card(console, name)?)?;
        Ok(())
    }

    pub fn delete_save(self: &Arc<Self>, console: Console, card: &str, save: &str) -> anyhow::Result<()> {
        let mut image = self.card(console, card)?;
        texel_cards::delete(console.into(), &mut image, save).map_err(|e| anyhow::anyhow!("{e}"))?;
        self.save_card(console, card, &image)
    }

    /// Copies a save to another card, or moves it there.
    pub fn copy_save(
        self: &Arc<Self>,
        console: Console,
        card: &str,
        save: &str,
        to: &str,
        away: bool,
    ) -> anyhow::Result<()> {
        ensure!(card != to, "that is the card it is on");
        let from = self.card(console, card)?;
        let mut image = self.card(console, to)?;
        texel_cards::copy(console.into(), &from, save, &mut image).map_err(|e| anyhow::anyhow!("{e}"))?;
        self.save_card(console, to, &image)?;
        // (Only once the copy is kept.)
        if away {
            self.delete_save(console, card, save)?;
        }
        Ok(())
    }

    // --- States -----------------------------------------------------------------

    pub(crate) fn state_path(&self, key: &str, slot: u8, extension: &str) -> PathBuf {
        // A serial, or an id: both plain.
        let key: String = key
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' })
            .collect();
        self.places
            .data
            .join("states")
            .join(key)
            .join(format!("{slot}.{extension}"))
    }

    /// A game's slots.
    pub fn states(&self, key: &str) -> Vec<StateSlot> {
        (1..=SLOTS)
            .map(|slot| {
                let saved = changed(&self.state_path(key, slot, "state"));
                let there = |e: &str| Some(self.state_path(key, slot, e)).filter(|p| saved.is_some() && p.is_file());
                StateSlot {
                    slot,
                    saved,
                    picture: there("png"),
                    bios: there("bios")
                        .and_then(|p| std::fs::read_to_string(p).ok())
                        .map(|b| b.trim().to_owned()),
                }
            })
            .collect()
    }

    pub(crate) fn delete_own_state(&self, key: &str, slot: u8) -> anyhow::Result<()> {
        for e in ["png", "bios"] {
            let _ = std::fs::remove_file(self.state_path(key, slot, e));
        }
        Ok(std::fs::remove_file(self.state_path(key, slot, "state"))?)
    }

    pub(crate) fn save_state(
        &self,
        key: &str,
        slot: u8,
        saved: &texel_player::Saved,
        bios: &str,
    ) -> anyhow::Result<()> {
        let picture = self.state_path(key, slot, "png");
        match &saved.picture {
            Some(p) => crate::write(&picture, p)?,
            None => {
                let _ = std::fs::remove_file(picture);
            }
        }
        if !bios.is_empty() {
            crate::write(&self.state_path(key, slot, "bios"), bios.as_bytes())?;
        }
        crate::write(&self.state_path(key, slot, "state"), &saved.state)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Places;

    fn app(dir: &Path) -> std::sync::Arc<App> {
        let places = Places {
            config: dir.join("config"),
            data: dir.join("data"),
            cache: dir.join("cache"),
        };
        App::new(places, |_| {}).unwrap()
    }

    #[test]
    fn a_game_has_the_cards_it_had_on_the_server() {
        let dir = tempfile::tempdir().unwrap();
        let a = app(dir.path());
        let mut e = Entry::console(Console::Ps1);
        e.serial = Some("SCES-02834".into());
        let here = [FIRST_CARD.to_owned(), String::new()];
        let there = ["server:7".to_owned(), String::new()];
        a.keep_listed("last-cards", br#"{"game":[7,null],"none":[null,null]}"#);
        // Not signed in, then only here, then never played there.
        e.server = Some("game".into());
        assert_eq!(a.cards_of(&e), here);
        crate::lock(&a.server).link = Some(std::sync::Arc::new(server::Link::nowhere()));
        for (id, cards) in [
            (None, &here),
            (Some("none"), &here),
            (Some("other"), &here),
            (Some("game"), &there),
        ] {
            e.server = id.map(str::to_owned);
            assert_eq!(a.cards_of(&e), *cards, "{id:?}");
        }
        // The first card here has saves of another game, then of this one.
        let path = a.card_path(Console::Ps1, FIRST_CARD).unwrap();
        for (save, cards) in [("BESCES-01420X", &there), ("BESCES-02834X", &here)] {
            let mut card = std::fs::read(&path).unwrap();
            // (The first block's entry: in use, one block, named, its sum.)
            card[128..256].fill(0);
            card[128..132].copy_from_slice(&0x51u32.to_le_bytes());
            card[132..136].copy_from_slice(&8192u32.to_le_bytes());
            card[136..138].fill(0xff);
            card[138..138 + save.len()].copy_from_slice(save.as_bytes());
            card[255] = card[128..255].iter().fold(0, |a, b| a ^ b);
            std::fs::write(&path, card).unwrap();
            assert_eq!(a.cards_of(&e), *cards, "{save}");
        }
    }

    #[test]
    fn cards_are_made_renamed_and_taken_in() {
        let dir = tempfile::tempdir().unwrap();
        let a = app(dir.path());
        for c in [Console::Ps1, Console::Ps2] {
            assert_eq!(a.card_names(c), [FIRST_CARD]);
        }
        assert!(a.new_card(Console::Ps1, " Memory card ").is_err());
        for bad in ["", "..", "a/b", "a\\b", ".x", &"x".repeat(61)] {
            assert!(a.new_card(Console::Ps1, bad).is_err(), "{bad}");
        }
        a.new_card(Console::Ps1, "Racing").unwrap();
        a.rename_card(Console::Ps1, "Racing", "Fighting").unwrap();
        assert!(a.rename_card(Console::Ps1, "Fighting", FIRST_CARD).is_err());
        assert_eq!(a.card_names(Console::Ps1), ["Fighting", FIRST_CARD]);
        let out = dir.path().join("Fighting.mcd");
        a.export_card(Console::Ps1, "Fighting", &out).unwrap();
        assert_eq!(a.import_card(Console::Ps1, &out).unwrap(), "Fighting 2");
        // Another console's, or nothing like a card: refused.
        assert!(a.import_card(Console::Ps2, &out).is_err());
        a.replace_card(Console::Ps1, "Fighting 2", &out).unwrap();
        assert!(a.replace_card(Console::Ps2, FIRST_CARD, &out).is_err());
        assert!(a.copy_save(Console::Ps1, FIRST_CARD, "x", FIRST_CARD, true).is_err());
        a.delete_card(Console::Ps1, "Fighting 2").unwrap();
        let cards = a.cards(Console::Ps1);
        assert_eq!(cards.len(), 2);
        assert!(cards.iter().all(|c| c.error.is_none() && c.info.is_some()));
        // A second start leaves them.
        drop(a);
        assert_eq!(app(dir.path()).card_names(Console::Ps1).len(), 2);
    }

    #[test]
    fn states_fill_slots() {
        let dir = tempfile::tempdir().unwrap();
        let a = app(dir.path());
        let saved = texel_player::Saved {
            state: vec![1, 2],
            picture: Some(vec![3]),
        };
        a.save_state("SLES-1", 2, &saved, "abc").unwrap();
        let slots = a.states("SLES-1");
        assert_eq!(slots.len(), 4);
        assert!(slots[0].saved.is_none() && slots[0].picture.is_none());
        assert!(slots[1].saved.is_some() && slots[1].picture.is_some());
        assert_eq!(slots[1].bios.as_deref(), Some("abc"));
        a.delete_own_state("SLES-1", 2).unwrap();
        assert!(
            a.states("SLES-1")
                .iter()
                .all(|s| s.saved.is_none() && s.picture.is_none())
        );
        assert!(a.delete_own_state("SLES-1", 2).is_err());
        // A key cannot leave its directory.
        assert!(
            a.state_path("../x", 1, "png")
                .starts_with(dir.path().join("data/states/___x"))
        );
    }
}
