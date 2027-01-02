//! Games on cartridges: a ROM each, here or on the server, and what each
//! game saved in its cartridge. A save is kept here, and in the user's
//! account of the server signed in to, where the web app plays with it too.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, bail, ensure};
use serde::Serialize;
use texel_library::codes::GameCodes;
use texel_library::images;
use texel_library::platform::Platform;
use texel_library::scan::{self, Game};
use texel_library::verify::FileCheck;
use texel_player::{self as player, Kind};

use crate::room::{Identity, RoomGame};
use crate::server::{self, Link, RemoteFiles, plain};
use crate::{App, Entry, lock};

/// No cartridge is larger.
const LARGEST: u64 = 64 << 20;
/// A game does not wait longer for the server's word on its save.
const PATIENCE: Duration = Duration::from_secs(8);

/// What No-Intro's names of chips' programs have.
pub(crate) const CHIP: &str = "(Enhancement Chip)";

/// The consoles whose games are played here, as they are listed.
pub fn played() -> impl Iterator<Item = Platform> {
    Platform::ALL
        .into_iter()
        .filter(|p| p.console().is_some() || player::cartridges(*p).is_some())
}

/// The colours to choose from (`player::Colours::from_name`), the usual
/// first.
fn colours(p: Platform) -> &'static [&'static str] {
    match p {
        Platform::Gb => &["greens", "greys", "color", "super"],
        Platform::Gbc => &["color", "super"],
        _ => &[],
    }
}

/// A console, for the interface.
#[derive(Clone, Debug, Serialize)]
pub struct Listed {
    pub id: &'static str,
    pub name: &'static str,
    pub cartridge: bool,
    pub colours: &'static [&'static str],
}

pub fn consoles() -> Vec<Listed> {
    played()
        .map(|p| Listed {
            id: p.key(),
            name: p.name(),
            cartridge: p.is_cartridge(),
            colours: colours(p),
        })
        .collect()
}

/// A code the player typed.
#[derive(Clone, Debug, Default, PartialEq, Serialize, serde::Deserialize)]
pub struct Typed {
    pub name: String,
    pub code: String,
}

/// As the PlayStation's are listed.
pub(crate) fn typed(codes: &[Typed]) -> GameCodes {
    GameCodes {
        available: true,
        patches: Vec::new(),
        cheats: codes
            .iter()
            .map(|c| texel_ps1::cheats::file::FileCode {
                name: c.name.clone(),
                kind: "Gameshark".into(),
                body: c.code.clone(),
                ..Default::default()
            })
            .collect(),
    }
}

/// What the server keeps a cartridge's saves under, whatever its file.
pub(crate) fn rom_key(crc: u32, size: u64) -> String {
    format!("rom-{crc:08x}-{size:x}")
}

pub(crate) fn key_of(g: &Game) -> Option<String> {
    g.rom().map(|(crc, size)| rom_key(crc, size))
}

pub(crate) fn key_in(files: &[FileCheck]) -> Option<String> {
    let f = files.first()?;
    Some(rom_key(u32::from_str_radix(f.crc.as_deref()?, 16).ok()?, f.size))
}

/// Of this console, by its name: a zip of something else has another (a
/// PlayStation disc's `.bin`).
pub(crate) fn is_rom(g: &Game) -> bool {
    let name = g.files.first().map(|f| Path::new(&f.name));
    let extension = name
        .and_then(|n| n.extension())
        .map(|e| e.to_string_lossy().to_lowercase());
    extension.is_some_and(|e| g.console.is_image(&e))
}

/// A cartridge for a second console.
#[derive(Clone, Debug, Serialize)]
pub struct Linkable {
    pub id: String,
    pub title: String,
    pub tags: Vec<String>,
    /// The one played.
    pub same: bool,
}

/// Those listed at once.
const LINKABLE: usize = 60;

/// A cartridge's size, by its key.
fn size_in(key: &str) -> u64 {
    let size = key.rsplit('-').next();
    size.and_then(|s| u64::from_str_radix(s, 16).ok()).unwrap_or(0)
}

/// What a game saved in its cartridge, for its page.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Saved {
    /// When (Unix seconds).
    pub saved: Option<u64>,
}

/// One of the saves kept, here or in the account.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CartridgeSave {
    /// What it is kept under: taken as a game's id by what is done to it.
    pub key: String,
    /// None: a cartridge nobody lists.
    pub console: Option<Platform>,
    pub title: Option<String>,
    pub tags: Vec<String>,
    /// The game's id in the list, if it is there.
    pub game: Option<String>,
    pub size: u64,
    /// Unix seconds.
    pub saved: u64,
    /// In the account too.
    pub server: bool,
}

/// As the server lists them.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct SaveThere {
    key: String,
    console: Option<Platform>,
    title: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    size: u64,
    saved_at: u64,
}

fn is_key(id: &str) -> bool {
    let parts = id.strip_prefix("rom-").and_then(|r| r.split_once('-'));
    parts.is_some_and(|(crc, size)| {
        crc.len() == 8 && !size.is_empty() && [crc, size].iter().all(|p| p.bytes().all(|b| b.is_ascii_hexdigit()))
    })
}

impl App {
    fn kind(e: &Entry) -> anyhow::Result<Kind> {
        player::cartridges(e.console).with_context(|| format!("there is no emulator for the {} yet", e.console.name()))
    }

    /// A game's ROM, here or from the server. Blocking.
    pub(crate) fn rom(&self, id: &str) -> anyhow::Result<Vec<u8>> {
        if let Some(id) = server::id_of(id) {
            return self.runtime.block_on(self.remote_rom(id));
        }
        let known = self.known();
        let game = known.library.game(id).context("the game is no longer in the library")?;
        let file = game.files.first().context("the cartridge's file was not found")?;
        ensure!(file.size <= LARGEST, "the cartridge's file is too large");
        let mut rom = vec![0; file.size as usize];
        scan::read_file(&mut images::Cache::default(), file, 0, &mut rom)?;
        Ok(rom)
    }

    /// Where a ROM of the server's is kept, and its file's version.
    fn kept_rom(&self, id: &str) -> [PathBuf; 2] {
        let dir = self.places.cache.join("server/roms");
        ["rom", "version"].map(|e| dir.join(format!("{}.{e}", plain(id))))
    }

    /// It can be played without the server.
    pub(crate) fn has_rom(&self, id: &str) -> bool {
        self.kept_rom(id).iter().all(|p| p.is_file())
    }

    async fn remote_rom(&self, id: &str) -> anyhow::Result<Vec<u8>> {
        let [rom, version] = self.kept_rom(id);
        let kept = || Some((std::fs::read(&rom).ok()?, std::fs::read_to_string(&version).ok()?));
        let fetch = async {
            let link = self.need_link()?;
            let facts: RemoteFiles = link.json(&format!("games/{id}")).await?;
            let file = facts.files.first().context("the cartridge's file was not found")?;
            ensure!(
                file.size > 0 && file.size <= LARGEST,
                "the cartridge's file is too large"
            );
            if let Some((data, v)) = kept()
                && v == file.version
            {
                return Ok(data);
            }
            let data = link.whole(&format!("games/{id}/files/0"), file.size).await?;
            ensure!(data.len() as u64 == file.size, "the cartridge came cut short");
            crate::write(&rom, &data)?;
            crate::write(&version, file.version.as_bytes())?;
            anyhow::Ok(data)
        };
        if self.server_answers() {
            match fetch.await {
                Ok(data) => return Ok(data),
                Err(e) if server::refused(&e) => return Err(e),
                Err(e) => tracing::info!(error = format!("{e:#}"), "a cartridge is played as it was kept"),
            }
        }
        kept()
            .map(|(data, _)| data)
            .context("the server does not answer, and this cartridge was never played here")
    }

    /// A version of a game the list does not show by itself: the server's,
    /// known from its page there.
    pub(crate) fn entry(&self, id: &str) -> Option<Entry> {
        let known = self.known();
        known.find(id).cloned().or_else(|| lock(&self.others).get(id).cloned())
    }

    /// Makes another version of a game known (`Entry::versions`), to open
    /// its page. Blocking.
    pub fn version(&self, id: &str) -> anyhow::Result<()> {
        if self.entry(id).is_some() {
            return Ok(());
        }
        let there = server::id_of(id).context("the game is no longer in the library")?;
        let facts = self.runtime.block_on(self.disc_facts(there))?;
        let game: server::RemoteVersion = serde_json::from_slice(&facts)?;
        let entry = self.known().remote_cartridge(&game.game, game.details, &game.files);
        lock(&self.others).insert(id.to_owned(), entry);
        Ok(())
    }

    // --- Saves --------------------------------------------------------------------

    /// What its save is kept under. Blocking: the server may be asked.
    fn save_key(&self, e: &Entry) -> anyhow::Result<String> {
        if e.key.starts_with("rom-") {
            return Ok(e.key.clone());
        }
        let id = server::id_of(&e.id).context("the cartridge cannot be read")?;
        let facts = self.runtime.block_on(self.disc_facts(id))?;
        let d: server::RemoteDetail = serde_json::from_slice(&facts)?;
        key_in(&d.files).context("the server does not tell this cartridge's checksum")
    }

    pub(crate) fn key_of_cartridge(&self, e: &Entry) -> anyhow::Result<String> {
        ensure!(e.cartridge, "{} is not on a cartridge", e.title);
        self.save_key(e)
    }

    fn save_path(&self, key: &str) -> PathBuf {
        self.places.data.join("cartridges").join(format!("{}.sav", plain(key)))
    }

    /// A save that another took the place of, kept as a file.
    fn set_aside(&self, key: &str, save: &[u8], why: &str) -> anyhow::Result<()> {
        let dir = self.places.data.join("cartridges/replaced");
        let path = (1..)
            .map(|n| dir.join(format!("{}-{n}.sav", plain(key))))
            .find(|p| !p.exists())
            .context("no free name")?;
        crate::write(&path, save)?;
        self.problem(format!("{why} The other one is kept in {}.", path.display()));
        Ok(())
    }

    /// The save the game goes on from, the server's when it is newer.
    fn cartridge_save(self: &Arc<Self>, key: &str) -> anyhow::Result<Option<Vec<u8>>> {
        let path = self.save_path(key);
        if let Some(link) = self.link().filter(|_| self.server_answers()) {
            let asked = self.runtime.block_on(async {
                tokio::time::timeout(PATIENCE, self.fetch_save(&link, key))
                    .await
                    .map_err(anyhow::Error::from)
                    .flatten()
            });
            if let Err(e) = asked {
                tracing::warn!(
                    error = format!("{e:#}"),
                    "asking the server for a cartridge's save failed"
                );
                // (It may have changed there when it answers again.)
                crate::write(&path.with_extension("left"), b"")?;
            }
        } else if self.link().is_some() {
            crate::write(&path.with_extension("left"), b"")?;
        }
        match std::fs::read(&path) {
            Ok(save) => Ok(Some(save)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).context("reading what was saved in the cartridge"),
        }
    }

    /// The server's save of a cartridge; none: it never saved.
    async fn there(link: &Link, key: &str) -> anyhow::Result<Option<Vec<u8>>> {
        let save = link.bytes(&format!("games/{key}/save")).await?;
        Ok(Some(save).filter(|s| !s.is_empty()))
    }

    /// Makes the save here the server's, unless it is the newer one: then it
    /// is sent.
    async fn fetch_save(&self, link: &Link, key: &str) -> anyhow::Result<()> {
        let path = self.save_path(key);
        let [base, unsent, left] = ["base", "unsent", "left"].map(|e| path.with_extension(e));
        let _one = self.sending.lock().await;
        if unsent.exists() {
            return self.send_save(link, key).await;
        }
        let here = std::fs::read(&path).ok();
        match (Self::there(link, key).await?, here) {
            (Some(theirs), here) => {
                if let Some(here) = here
                    && here != theirs
                    // Saved here before signing in.
                    && !base.exists()
                {
                    self.set_aside(
                        key,
                        &here,
                        "This game has a save in your account, and another on this computer: yours on the server is \
                         played.",
                    )?;
                }
                crate::write(&path, &theirs)?;
                crate::write(&base, &theirs)?;
            }
            // Deleted there.
            (None, Some(_)) if base.exists() => {
                std::fs::remove_file(&path)?;
                std::fs::remove_file(&base)?;
            }
            (None, Some(_)) => {
                crate::write(&unsent, b"")?;
                return self.send_save(link, key).await;
            }
            (None, None) => {}
        }
        let _ = std::fs::remove_file(left);
        Ok(())
    }

    /// Sends the save here; one the server got from elsewhere while it was
    /// out of reach is kept as a file. (`sending` is held.)
    async fn send_save(&self, link: &Link, key: &str) -> anyhow::Result<()> {
        let path = self.save_path(key);
        let [base, unsent, left] = ["base", "unsent", "left"].map(|e| path.with_extension(e));
        let Ok(ours) = std::fs::read(&path) else {
            let _ = std::fs::remove_file(unsent);
            return Ok(());
        };
        if left.exists()
            && let Some(theirs) = Self::there(link, key).await?
            && theirs != ours
            && std::fs::read(&base).ok().as_ref() != Some(&theirs)
        {
            self.set_aside(
                key,
                &theirs,
                "A cartridge's save changed on the server while it was out of reach: the one made here took its place.",
            )?;
        }
        link.put(&format!("games/{key}/save"), ours.clone()).await?;
        crate::write(&base, &ours)?;
        let _ = std::fs::remove_file(left);
        // Unless the game saved again meanwhile.
        if std::fs::read(&path).is_ok_and(|now| now == ours) {
            let _ = std::fs::remove_file(unsent);
        }
        Ok(())
    }

    /// The same, for a save just made: told when it cannot be.
    async fn send_or_tell(&self, link: &Link, key: &str) {
        let _one = self.sending.lock().await;
        let path = self.save_path(key);
        if !path.with_extension("unsent").exists() {
            return;
        }
        if let Err(e) = self.send_save(link, key).await {
            let left = path.with_extension("left");
            tracing::warn!(error = format!("{e:#}"), "sending a cartridge's save failed");
            // (Once: games save often.)
            if !left.exists() {
                let _ = crate::write(&left, b"");
                self.problem(format!(
                    "What the game saved is not on the server yet, and is kept here until it is: {e:#}"
                ));
            }
        }
    }

    /// Those made while the server did not answer.
    pub(crate) async fn send_saves(&self, link: &Link) {
        let dir = std::fs::read_dir(self.places.data.join("cartridges"));
        for path in dir.into_iter().flatten().flatten().map(|e| e.path()) {
            if path.extension().is_some_and(|e| e == "unsent")
                && let Some(key) = path.file_stem().and_then(|s| s.to_str())
            {
                self.send_or_tell(link, key).await;
            }
        }
    }

    /// Signed out: the saves here are this computer's alone again.
    pub(crate) fn forget_bases(&self) {
        let dir = std::fs::read_dir(self.places.data.join("cartridges"));
        for path in dir.into_iter().flatten().flatten().map(|e| e.path()) {
            if path
                .extension()
                .is_some_and(|e| e == "base" || e == "unsent" || e == "left")
            {
                let _ = std::fs::remove_file(path);
            }
        }
    }

    /// The game saved: kept here, and sent in the background.
    pub(crate) fn keep_save(self: &Arc<Self>, key: &str, save: &[u8]) -> anyhow::Result<()> {
        let path = self.save_path(key);
        if let Some(link) = self.link() {
            // (First: a save without its mark would be lost to the server's.)
            crate::write(&path.with_extension("unsent"), b"")?;
            crate::write(&path, save)?;
            let (app, key) = (self.clone(), key.to_owned());
            self.runtime.spawn(async move { app.send_or_tell(&link, &key).await });
        } else {
            crate::write(&path, save)?;
        }
        Ok(())
    }

    fn cartridge(&self, id: &str) -> anyhow::Result<Entry> {
        let e = self.entry(id).context("the game is no longer in the library")?;
        ensure!(e.cartridge, "this game saves on memory cards");
        Ok(e)
    }

    /// What a game's save is kept under, or a save's own.
    fn key_for(&self, id: &str) -> anyhow::Result<String> {
        if is_key(id) {
            return Ok(id.to_owned());
        }
        self.save_key(&self.cartridge(id)?)
    }

    /// Everything saved in cartridges, the latest first. Blocking.
    pub fn cartridge_saves(&self) -> anyhow::Result<Vec<CartridgeSave>> {
        let there: Vec<SaveThere> = match self.link().filter(|_| self.server_answers()) {
            Some(link) => match self.runtime.block_on(link.json("cartridge-saves")) {
                Ok(list) => list,
                // (Older servers have none.)
                Err(e) => {
                    tracing::info!(
                        error = format!("{e:#}"),
                        "the server's list of cartridges' saves did not come"
                    );
                    Vec::new()
                }
            },
            None => Vec::new(),
        };
        let known = self.known();
        let game = |key: &str| known.cartridge(key);
        let mut out = Vec::new();
        let dir = std::fs::read_dir(self.places.data.join("cartridges"));
        for path in dir.into_iter().flatten().flatten().map(|e| e.path()) {
            let key = path.file_stem().and_then(|s| s.to_str()).filter(|s| is_key(s));
            let (Some(key), Ok(meta)) = (key, path.metadata()) else {
                continue;
            };
            if path.extension().is_none_or(|e| e != "sav") {
                continue;
            }
            let (e, also) = (game(key), there.iter().find(|s| s.key == key));
            out.push(CartridgeSave {
                key: key.to_owned(),
                console: e.map(|e| e.console).or(also.and_then(|s| s.console)),
                title: e
                    .map(|e| e.title.clone())
                    .or_else(|| also.and_then(|s| s.title.clone())),
                tags: e
                    .map(|e| e.tags.clone())
                    .or_else(|| also.map(|s| s.tags.clone()))
                    .unwrap_or_default(),
                game: e.map(|e| e.id.clone()),
                size: meta.len(),
                saved: crate::saves::changed(&path).unwrap_or(0),
                server: also.is_some(),
            });
        }
        let only_there: Vec<_> = there
            .into_iter()
            .filter(|s| out.iter().all(|o| o.key != s.key))
            .collect();
        out.extend(only_there.into_iter().map(|s| CartridgeSave {
            game: game(&s.key).map(|e| e.id.clone()),
            title: s.title.map(|t| crate::shown_title(&t)),
            key: s.key,
            console: s.console,
            tags: s.tags,
            size: s.size,
            saved: s.saved_at,
            server: true,
        }));
        out.sort_by_key(|s| std::cmp::Reverse(s.saved));
        Ok(out)
    }

    fn unused(&self, key: &str) -> anyhow::Result<()> {
        let running = lock(&self.running);
        ensure!(
            running.as_ref().is_none_or(|r| !r.plays(key)),
            "the game is being played"
        );
        Ok(())
    }

    /// When a game last saved, here or on the server. Blocking.
    pub fn saved(self: &Arc<Self>, id: &str) -> anyhow::Result<Saved> {
        let key = self.save_key(&self.cartridge(id)?)?;
        // (Not under the game that runs.)
        if self.unused(&key).is_ok() {
            self.cartridge_save(&key)?;
        }
        Ok(Saved {
            saved: crate::saves::changed(&self.save_path(&key)),
        })
    }

    /// Puts another emulator's file in a save's place. Blocking.
    pub fn import_save(self: &Arc<Self>, id: &str, file: &Path) -> anyhow::Result<()> {
        let e = self.cartridge(id)?;
        let key = self.save_key(&e)?;
        self.unused(&key)?;
        ensure!(std::fs::metadata(file)?.len() <= 1 << 20, "that file is not a save");
        let save = std::fs::read(file)?;
        if let Err(why) = player::check_save(Self::kind(&e)?, &self.rom(id)?, &save) {
            bail!("{why}");
        }
        // (What is here first: the newest, which this replaces.)
        self.cartridge_save(&key)?;
        self.keep_save(&key, &save)
    }

    pub fn export_save(self: &Arc<Self>, id: &str, to: &Path) -> anyhow::Result<()> {
        let key = self.key_for(id)?;
        // (It may be in the account only.)
        if self.unused(&key).is_ok() {
            self.cartridge_save(&key)?;
        }
        let path = self.save_path(&key);
        crate::write(to, &std::fs::read(path).context("the game saved nothing yet")?)?;
        Ok(())
    }

    /// Deletes a save, in the account too. Blocking.
    pub fn delete_cartridge_save(self: &Arc<Self>, id: &str) -> anyhow::Result<()> {
        let key = self.key_for(id)?;
        self.unused(&key)?;
        if let Some(link) = self.link() {
            match self.runtime.block_on(link.delete(&format!("games/{key}/save"))) {
                Err(e) if server::status_of(&e) != Some(404) => return Err(e),
                _ => {}
            }
        }
        let path = self.save_path(&key);
        for e in ["sav", "base", "unsent", "left"] {
            let _ = std::fs::remove_file(path.with_extension(e));
        }
        Ok(())
    }

    /// A game's cartridge, with what it saved. Blocking.
    pub(crate) fn insert(self: &Arc<Self>, e: &Entry) -> anyhow::Result<player::Cartridge> {
        let mut c = self.blank(e)?;
        c.save = self.cartridge_save(&c.key)?;
        Ok(c)
    }

    /// The same as it was sold. Blocking.
    fn blank(&self, e: &Entry) -> anyhow::Result<player::Cartridge> {
        Self::kind(e)?;
        let rom = self.rom(&e.id)?;
        let mut crc = flate2::Crc::new();
        crc.update(&rom);
        let key = rom_key(crc.sum(), rom.len() as u64);
        // (With its marks: a console's region may be told by it alone.)
        let known = self.known();
        let file = known.library.game(&e.id).and_then(|g| g.files.first());
        let name = file.map(|f| f.name.clone()).or_else(|| e.name.clone());
        let name = name.unwrap_or_else(|| format!("{} ({})", e.title, e.tags.join(") (")));
        Ok(player::Cartridge {
            name,
            rom,
            save: None,
            key,
        })
    }

    /// The program of the cartridge's chip, when it needs one and the library
    /// has it. A room's guest may do without: the host's state brings it.
    /// Blocking.
    pub(crate) fn chip_program(&self, e: &Entry, rom: &[u8], guest: bool) -> Option<Vec<u8>> {
        let name = player::program_needed(player::cartridges(e.console)?, rom)?;
        let known = self.known();
        let named = |file: &str| {
            let file = file.rsplit(['/', '#']).next().unwrap_or(file);
            file.strip_prefix(name).is_some_and(|rest| rest.starts_with(" (")) && file.contains(CHIP)
        };
        let here = known.library.bios.iter().filter(|b| b.console == e.console);
        let here = here.map(|b| (&b.id, &b.file));
        let there = known.remote.chips.iter().filter(|c| c.console == e.console.key());
        let program = here
            .chain(there.map(|c| (&c.id, &c.file)))
            .filter(|(_, file)| named(file))
            .find_map(|(id, _)| self.read_bios(id).ok());
        program.or_else(|| guest.then(Vec::new))
    }

    // --- A second console, and rooms ----------------------------------------------

    /// The cartridges that fit the other end of a game's cable, whose titles
    /// have these words: the same game first.
    pub fn linkable(&self, id: &str, search: &str) -> Vec<Linkable> {
        let known = self.known();
        let Some(first) = self.entry(id) else {
            return Vec::new();
        };
        let kind = player::cartridges(first.console).map(Kind::links);
        let wanted = search.to_lowercase();
        let fits = |e: &&Entry| {
            let title = e.title.to_lowercase();
            e.cartridge
                && e.error.is_none()
                && player::cartridges(e.console) == kind
                && wanted.split_whitespace().all(|w| title.contains(w))
        };
        let others = known.entries().iter().filter(|e| e.id != first.id);
        std::iter::once(&first)
            .chain(others)
            .filter(fits)
            .take(LINKABLE)
            .map(|e| Linkable {
                id: e.id.clone(),
                title: e.title.clone(),
                tags: e.tags.clone(),
                same: e.id == first.id,
            })
            .collect()
    }

    /// Another console with this cartridge, linked as `id`; `mine`: this
    /// player's, saved, unless another console here has the same.
    pub(crate) fn second(self: &Arc<Self>, e: &Entry, id: u32, mine: bool) -> anyhow::Result<player::Second> {
        let mut cartridge = self.blank(e)?;
        let keeps = mine && {
            let mut running = lock(&self.running);
            let free = running.as_ref().is_none_or(|r| !r.plays(&cartridge.key));
            if let Some(r) = running.as_mut().filter(|_| free) {
                r.others.push((id, cartridge.key.clone()));
            }
            free
        };
        if keeps {
            cartridge.save = self
                .cartridge_save(&cartridge.key)
                .inspect_err(|_| self.unplugged(id))?;
        } else {
            cartridge.key.clear();
        }
        Ok(player::Second {
            id,
            by: 0,
            cartridge,
            colours: self.colours(e.console),
            mine,
        })
    }

    /// One without a cartridge, which the first sends a game.
    #[allow(clippy::unused_self)]
    pub(crate) fn bare(&self, id: u32) -> player::Second {
        player::Second {
            id,
            by: 0,
            cartridge: player::Cartridge::default(),
            colours: player::Colours::default(),
            mine: true,
        }
    }

    /// A cartridge as a room's members are told of it: the server's, when it
    /// has the same; else one each of them has a copy of. Blocking.
    pub(crate) fn as_room_cartridge(&self, e: &Entry, key: &str) -> RoomGame {
        let there = match server::id_of(&e.id) {
            Some(id) => Some(id.to_owned()),
            None => self.twin(e, key),
        };
        let local = there.is_none().then(|| Identity {
            console: e.console,
            title: Some(e.title.clone()),
            serial: None,
            size: size_in(key),
            hash: key.to_owned(),
            bios_name: None,
        });
        RoomGame {
            game: there.unwrap_or_else(|| key.to_owned()),
            bios: String::new(),
            codes: None,
            local,
            links: Vec::new(),
        }
    }

    /// The server's id of a cartridge here, if it has the same one.
    fn twin(&self, e: &Entry, key: &str) -> Option<String> {
        let known = self.known();
        let facts = |id: &str| {
            let facts = self.runtime.block_on(self.disc_facts(id)).ok()?;
            serde_json::from_slice::<server::RemoteDetail>(&facts).ok()
        };
        let is_it = |d: &server::RemoteDetail| key_in(&d.files).as_deref() == Some(key);
        let listed = known.remote.games.iter().filter(|g| g.console == e.console);
        for g in listed.filter(|g| g.title == e.sort || (g.name.is_some() && g.name == e.name)) {
            let Some(d) = facts(&g.id) else { continue };
            if is_it(&d) {
                return Some(g.id.clone());
            }
            // The list shows one of its versions.
            let versions = d.versions.iter().filter(|v| v.tags == e.tags);
            for v in versions {
                if facts(&v.id).is_some_and(|d| is_it(&d)) {
                    return Some(v.id.clone());
                }
            }
        }
        None
    }

    /// A cartridge of a room's, here or on the server. Blocking.
    pub(crate) fn room_entry(&self, game: &str, local: Option<&Identity>) -> anyhow::Result<Entry> {
        let known = self.known();
        let here = |key: &str| known.cartridge(key).filter(|e| e.here).cloned();
        if let Some(l) = local {
            return here(&l.hash).with_context(|| {
                format!(
                    "the room plays \"{}\" from a player's computer, and everyone needs the same file: put it in one \
                     of your games folders",
                    l.title.as_deref().unwrap_or("a cartridge")
                )
            });
        }
        let id = format!("{}{game}", server::PREFIX);
        self.version(&id)?;
        let e = self.entry(&id).context("the room's game was not found")?;
        Ok(here(&e.key).unwrap_or(e))
    }

    /// The same, to be played with a room: what it saves is the host's.
    pub(crate) fn room_cartridge(
        &self,
        game: &str,
        local: Option<&Identity>,
    ) -> anyhow::Result<(Entry, player::Cartridge)> {
        let e = self.room_entry(game, local)?;
        let mut cartridge = self.blank(&e)?;
        cartridge.key.clear();
        Ok((e, cartridge))
    }

    /// Whether a Game Boy Advance's own BIOS is at hand, here or on the
    /// server.
    pub fn has_advance_bios(&self) -> bool {
        let known = self.known();
        known.library.bios.iter().any(|b| b.id == player::ADVANCE_BIOS) || known.bios_on_server(player::ADVANCE_BIOS)
    }

    /// The BIOS to start a cartridge's console with (empty: Texel's, or none
    /// at all). For a room, one everybody can have.
    pub(crate) fn cartridge_bios(&self, p: Platform, in_room: bool) -> String {
        let at_hand = || {
            if in_room {
                self.known().bios_on_server(player::ADVANCE_BIOS)
            } else {
                self.has_advance_bios()
            }
        };
        if p == Platform::Gba && self.settings().advance_bios && at_hand() {
            player::ADVANCE_BIOS.to_owned()
        } else {
            String::new()
        }
    }

    /// A game's colours, as chosen for its console.
    pub(crate) fn colours(&self, p: Platform) -> player::Colours {
        let chosen = self.settings().colours.get(p.key()).cloned();
        let chosen = chosen.filter(|c| colours(p).contains(&c.as_str()));
        player::Colours::from_name(chosen.as_deref().or(colours(p).first().copied()).unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::Mutex;

    use super::*;
    use crate::{Event, Places};

    const KEY: &str = "rom-0a1b2c3d-8000";

    fn app(dir: &Path, heard: impl Fn(Event) + Send + Sync + 'static) -> Arc<App> {
        let places = Places {
            config: dir.join("config"),
            data: dir.join("data"),
            cache: dir.join("cache"),
        };
        App::new(places, heard).unwrap()
    }

    /// A server that keeps files only, by their paths.
    type Files = Arc<Mutex<HashMap<String, Vec<u8>>>>;

    fn serve() -> (Arc<Link>, Files) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let link = Link::at(format!("http://{}", listener.local_addr().unwrap()));
        let files = Files::default();
        let kept = files.clone();
        std::thread::spawn(move || {
            for mut to in listener.incoming().flatten() {
                let mut from = BufReader::new(to.try_clone().unwrap());
                let mut lines = Vec::new();
                loop {
                    let mut line = String::new();
                    if from.read_line(&mut line).unwrap_or(0) <= 2 {
                        break;
                    }
                    lines.push(line.to_ascii_lowercase());
                }
                let Some(mut first) = lines.first().map(|l| l.split(' ')) else {
                    continue;
                };
                let (what, path) = (first.next().unwrap(), first.next().unwrap().to_owned());
                let size = lines.iter().find_map(|l| l.strip_prefix("content-length:"));
                let mut body = vec![0; size.map_or(0, |s| s.trim().parse().unwrap())];
                from.read_exact(&mut body).unwrap();
                let mut files = lock(&kept);
                let answer = match what {
                    "put" => files.insert(path, body).map(|_| Vec::new()),
                    "delete" => files.remove(&path).map(|_| Vec::new()),
                    _ => files.get(&path).cloned(),
                };
                let answer = answer.unwrap_or_default();
                let status = if answer.is_empty() { "204 No Content" } else { "200 OK" };
                let head = format!("HTTP/1.1 {status}\r\nconnection: close\r\n");
                let length = match answer.len() {
                    0 => "\r\n".to_owned(),
                    n => format!("content-length: {n}\r\n\r\n"),
                };
                let _ = to.write_all(&[head.as_bytes(), length.as_bytes(), &answer].concat());
            }
        });
        (Arc::new(link), files)
    }

    #[test]
    fn a_save_follows_its_player() {
        let dir = tempfile::tempdir().unwrap();
        let (to, problems) = std::sync::mpsc::channel();
        let a = app(dir.path(), move |e| {
            if let Event::Problem { text } = e {
                let _ = to.send(text);
            }
        });
        let (link, files) = serve();
        let there = format!("/api/games/{KEY}/save");
        let set = |s: Option<&[u8]>| match s {
            Some(s) => lock(&files).insert(there.clone(), s.to_vec()),
            None => lock(&files).remove(&there),
        };
        let get = || lock(&files).get(&there).cloned();
        let here = || a.cartridge_save(KEY).unwrap();
        let sign_in = |on: bool| lock(&a.server).link = on.then(|| link.clone());
        let sent = || {
            let unsent = a.save_path(KEY).with_extension("unsent");
            for _ in 0..500 {
                if !unsent.exists() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("never sent");
        };

        // Signed out, here only; the account has none: it gets this one.
        assert_eq!(here(), None);
        a.keep_save(KEY, b"one").unwrap();
        assert_eq!((here().unwrap(), get()), (b"one".to_vec(), None));
        sign_in(true);
        assert_eq!((here().unwrap(), get().unwrap()), (b"one".to_vec(), b"one".to_vec()));
        // Played here, then in a browser.
        a.keep_save(KEY, b"two").unwrap();
        sent();
        assert_eq!(get().unwrap(), b"two");
        set(Some(b"three"));
        assert_eq!(here().unwrap(), b"three");
        // Deleted there.
        set(None);
        assert_eq!(here(), None);
        assert!(problems.try_recv().is_err(), "nothing to tell so far");

        // One of this computer's alone, and another in the account.
        set(Some(b"theirs"));
        crate::write(&a.save_path(KEY), b"ours").unwrap();
        assert_eq!(here().unwrap(), b"theirs");
        let replaced = |n: u32| {
            let dir = a.places.data.join("cartridges/replaced");
            std::fs::read(dir.join(format!("{KEY}-{n}.sav"))).ok()
        };
        assert_eq!(replaced(1).unwrap(), b"ours");
        assert!(problems.recv().unwrap().contains("-1.sav"));

        // The server is out of reach while both change: the one here stays.
        lock(&a.server).link = Some(Arc::new(Link::nowhere()));
        assert_eq!(here().unwrap(), b"theirs");
        a.keep_save(KEY, b"away").unwrap();
        set(Some(b"elsewhere"));
        sign_in(true);
        assert_eq!((here().unwrap(), get().unwrap()), (b"away".to_vec(), b"away".to_vec()));
        assert_eq!(replaced(2).unwrap(), b"elsewhere");

        // Deleted here: there too.
        a.delete_cartridge_save(KEY).unwrap();
        assert_eq!((here(), get()), (None, None));
    }

    #[test]
    fn keys_are_the_servers() {
        assert_eq!(rom_key(0x0a1b_2c3d, 0x8000), KEY);
        assert!(is_key(KEY));
        for other in [
            "rom-0a1b2c3d",
            "rom-0a1b2c3d-",
            "rom-0a1b2c3-8000",
            "rom-../etc/-8",
            "0a1b2c3d-8000",
        ] {
            assert!(!is_key(other), "{other}");
        }
    }

    #[test]
    fn a_title_is_listed_once_with_its_versions() {
        let dir = tempfile::tempdir().unwrap();
        let games = dir.path().join("games");
        std::fs::create_dir_all(&games).unwrap();
        let names = [
            "Tests (Japan).gb",
            "Tests (USA, Europe).gb",
            "Other (Europe).gbc",
            "Another (Europe).SFC",
            "DSP4 (World) (Enhancement Chip).bin",
            "not one.bin",
        ];
        for (n, name) in names.iter().enumerate() {
            std::fs::write(games.join(name), vec![n as u8; 32768]).unwrap();
        }
        let (to, from) = std::sync::mpsc::channel();
        let a = app(dir.path(), move |e| {
            let _ = to.send(e);
        });
        a.change(|s| {
            s.online = false;
            s.games.push(games.clone());
            s.colours.insert("gb".into(), "greys".into());
            s.colours.insert("gbc".into(), "greens".into());
        });
        while !matches!(from.recv().unwrap(), Event::Scanning { on: false, .. }) {}
        let list: Vec<Entry> = a.games().into_iter().filter(|e| e.cartridge).collect();
        assert_eq!(list.len(), 3, "{list:?}");
        assert!(
            list.iter()
                .any(|e| (e.console, &*e.title) == (Platform::Snes, "Another"))
        );
        // (A chip's program is no damaged disc.)
        assert!(!a.games().iter().any(|e| e.title.contains("DSP4")), "{:?}", a.games());
        let tests = list.iter().find(|e| e.title == "Tests").unwrap();
        assert_eq!((tests.console, tests.versions.len()), (Platform::Gb, 2));
        assert!(tests.key.starts_with("rom-"), "{}", tests.key);
        for v in &tests.versions {
            let e = a.game(&v.id).unwrap();
            assert_eq!((e.title.as_str(), e.versions.len()), ("Tests", 2));
            assert_eq!(a.rom(&v.id).unwrap().len(), 32768);
        }
        // A chip's program is found next to the games.
        let snes = list.iter().find(|e| e.console == Platform::Snes).unwrap();
        let mut game = vec![0x78; 0x10000];
        game[0x7FC0..0x7FD5].copy_from_slice(b"TOP GEAR 3000        ");
        game[0x7FD5..0x7FDB].copy_from_slice(&[0x20, 0x03, 0x0A, 0x01, 0x01, 0x33]);
        game[0x7FDC..0x7FE0].copy_from_slice(&[0xFF, 0xFF, 0x00, 0x00]);
        game[0x7FFC..0x7FFE].copy_from_slice(&[0x00, 0x80]);
        assert_eq!(
            a.chip_program(snes, &game, false).as_deref(),
            Some(&vec![4u8; 32768][..])
        );
        // Chosen colours count where they can be chosen only.
        assert_eq!(a.colours(Platform::Gb), player::Colours::Greys);
        assert_eq!(a.colours(Platform::Gbc), player::Colours::Color);
    }

    #[test]
    fn a_second_cartridge_is_found_and_told_to_a_room() {
        let dir = tempfile::tempdir().unwrap();
        let games = dir.path().join("games");
        std::fs::create_dir_all(&games).unwrap();
        for (n, name) in ["Red (Europe).gb", "Blue (Europe).gbc", "Far Away (Europe).gba"]
            .iter()
            .enumerate()
        {
            std::fs::write(games.join(name), vec![n as u8; 32768]).unwrap();
        }
        let (to, from) = std::sync::mpsc::channel();
        let a = app(dir.path(), move |e| {
            let _ = to.send(e);
        });
        a.change(|s| {
            s.online = false;
            s.games.push(games.clone());
        });
        while !matches!(from.recv().unwrap(), Event::Scanning { on: false, .. }) {}
        let titled = |t: &str| a.games().into_iter().find(|e| e.title == t).unwrap();
        let (red, blue) = (titled("Red"), titled("Blue"));
        // Those of a console with the same cable only, the same game first.
        let linkable = |search: &str| -> Vec<(String, bool)> {
            let found = a.linkable(&red.id, search).into_iter();
            found.map(|l| (l.title, l.same)).collect()
        };
        assert_eq!(linkable(""), [("Red".to_owned(), true), ("Blue".to_owned(), false)]);
        assert_eq!(linkable("BLU"), [("Blue".to_owned(), false)]);
        assert!(linkable("far").is_empty());

        // One's own is saved, another's is not.
        let key = a.key_of_cartridge(&blue).unwrap();
        a.keep_save(&key, b"mine").unwrap();
        let own = a.second(&blue, 1, true).unwrap().cartridge;
        assert_eq!(
            (own.key.as_str(), own.save.as_deref()),
            (key.as_str(), Some(&b"mine"[..]))
        );
        let theirs = a.second(&blue, 2, false).unwrap().cartridge;
        assert_eq!((theirs.key.as_str(), theirs.save), ("", None));

        // Without a server that has it, each member needs a copy.
        let told = a.as_room_cartridge(&blue, &key);
        let local = told.local.clone().unwrap();
        assert_eq!((told.game.as_str(), told.bios.as_str()), (key.as_str(), ""));
        assert_eq!((local.hash.as_str(), local.size), (key.as_str(), 32768));
        let (e, played) = a.room_cartridge(&told.game, Some(&local)).unwrap();
        assert_eq!((e.id, played.key.as_str()), (blue.id, ""));
        let absent = Identity {
            hash: KEY.into(),
            ..local
        };
        let error = a.room_entry(KEY, Some(&absent)).unwrap_err().to_string();
        assert!(error.contains("\"Blue\""), "{error}");
    }
}
