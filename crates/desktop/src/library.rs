//! The library: the games and BIOSes in the directories chosen, named and
//! grouped as the web app does, their covers and codes.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use serde::Serialize;
use texel_library::artwork::{self, ImageKind};
use texel_library::codes::{CodeDb, GameCodes};
use texel_library::dat::{self, AllDats};
use texel_library::names::{self, DiscGroup, Identity};
use texel_library::scan::{self, Bios, Console, Game, Library, Root};
use texel_library::{codes, openbios};

use crate::server::{self, PREFIX, Remote, RemoteBios};
use crate::{App, Event, lock};

/// What a look through the directories found.
#[derive(Default)]
pub(crate) struct Known {
    pub library: Library,
    pub dats: Arc<AllDats>,
    pub codes: Arc<CodeDb>,
    /// By game.
    identities: HashMap<String, Identity>,
    groups: HashMap<String, DiscGroup>,
    entries: Vec<Entry>,
    /// Those here, then the server's others.
    bioses: Vec<BiosEntry>,
    /// What the server has.
    pub remote: Arc<Remote>,
}

/// A game, as listed: its first disc, when it has several.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub id: String,
    /// What its saves and settings are kept under: its serial, which stays
    /// when its files move, else its id.
    pub key: String,
    pub console: Console,
    pub title: String,
    /// What the list is sorted by ("Sims, The": under S).
    pub sort: String,
    /// Region, languages, revision...
    pub tags: Vec<String>,
    pub serial: Option<String>,
    /// All its discs' ids, in order.
    pub discs: Vec<String>,
    /// Why it cannot be played.
    pub error: Option<String>,
    pub size: u64,
    /// When it was last played (Unix seconds).
    pub played: Option<u64>,
    /// Its files are on this computer.
    pub here: bool,
    /// Its id on the server signed in to, when it is there: its save states
    /// there can be used.
    pub server: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BiosEntry {
    /// 16 digits of its SHA-1.
    pub id: String,
    pub console: Console,
    pub name: String,
    pub region: String,
    pub version: Option<String>,
    pub date: Option<String>,
    pub file: String,
    /// A dump known to be good.
    pub verified: Option<bool>,
    pub open_source: bool,
    pub here: bool,
}

/// A cheat or patch code, as listed.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Code {
    /// `p:` or `c:`, then its name.
    pub id: String,
    pub name: String,
    pub group: String,
    pub description: Option<String>,
    pub author: Option<String>,
    /// Its choices: a name and a value.
    pub options: Vec<(String, u32)>,
    pub range: Option<(u32, u32)>,
    /// Why it cannot run here.
    pub why_not: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeList {
    pub patches: Vec<Code>,
    pub cheats: Vec<Code>,
}

/// The covers being looked for, and those that are not to be found.
#[derive(Default)]
pub(crate) struct Covers {
    asked: HashSet<String>,
}

/// Redump's "Sims, The - Bustin' Out" reads "The Sims - Bustin' Out".
pub fn shown_title(title: &str) -> String {
    const ARTICLES: [&str; 19] = [
        "The", "A", "An", "Le", "La", "Les", "L'", "Der", "Die", "Das", "El", "Los", "Las", "Il", "Lo", "Gli", "De",
        "Het", "Une",
    ];
    let (name, rest) = title.find(" - ").map_or((title, ""), |i| title.split_at(i));
    match name.rsplit_once(", ") {
        Some((name, article)) if ARTICLES.contains(&article) => {
            let space = if article.ends_with('\'') { "" } else { " " };
            format!("{article}{space}{name}{rest}")
        }
        _ => title.to_owned(),
    }
}

/// A game's region, from its tags or its serial.
pub(crate) fn region(tags: &[String], serial: Option<&str>) -> Option<&'static str> {
    const PAL: [&str; 11] = [
        "Europe",
        "Germany",
        "France",
        "Spain",
        "Italy",
        "UK",
        "Australia",
        "Netherlands",
        "Sweden",
        "Scandinavia",
        "Belgium",
    ];
    let has = |names: &[&str]| tags.iter().flat_map(|t| t.split(", ")).any(|t| names.contains(&t));
    if has(&PAL) {
        return Some("PAL");
    }
    if has(&["USA", "Canada"]) {
        return Some("NTSC-U");
    }
    if has(&["Japan", "Asia", "Korea"]) {
        return Some("NTSC-J");
    }
    match serial?.get(..4)? {
        "SLES" | "SCES" | "SLED" | "SCED" => Some("PAL"),
        "SLUS" | "SCUS" | "SLUD" | "SCUD" => Some("NTSC-U"),
        "SLPS" | "SCPS" | "SLPM" | "SCPM" => Some("NTSC-J"),
        _ => None,
    }
}

impl Entry {
    /// A room's game that the library does not list.
    pub(crate) fn of_room(console: Console, disc: &str) -> Self {
        Self {
            id: disc.to_owned(),
            key: disc.to_owned(),
            console,
            title: String::new(),
            sort: String::new(),
            tags: Vec::new(),
            serial: None,
            discs: vec![disc.to_owned()],
            error: None,
            size: 0,
            played: None,
            here: false,
            server: None,
        }
    }
}

impl Known {
    fn new(library: Library, dats: Arc<AllDats>, codes: Arc<CodeDb>, remote: Arc<Remote>) -> Self {
        let mut identities: HashMap<String, Identity> = HashMap::new();
        for g in &library.games {
            // (Its files are not hashed here: names come from serials and
            // sizes.)
            identities.insert(g.id.clone(), names::identify(dats.get(g.console), g, |_| None));
        }
        let groups = names::disc_groups(&dats, &library, |g| identities.get(&g.id).and_then(|i| i.name.clone()));
        let mut known = Self {
            library,
            dats,
            codes,
            identities,
            groups,
            entries: Vec::new(),
            bioses: Vec::new(),
            remote: remote.clone(),
        };
        known.entries = known
            .library
            .games
            .iter()
            .filter(|g| {
                known
                    .groups
                    .get(&g.id)
                    .and_then(|d| d.discs.first())
                    .is_none_or(|first| first.id == g.id)
            })
            .map(|g| known.entry(g))
            .collect();
        known.bioses = known.library.bios.iter().map(|b| known.bios_entry(b)).collect();
        known.add_remote(&remote);
        known.entries.sort_by_cached_key(|e| e.sort.to_lowercase());
        known
    }

    fn entry(&self, g: &Game) -> Entry {
        let identity = self.identities.get(&g.id);
        let title = identity.map_or_else(|| g.fallback_title(), |i| i.title.clone());
        Entry {
            id: g.id.clone(),
            key: g.serial.clone().unwrap_or_else(|| g.id.clone()),
            console: g.console,
            title: shown_title(&title),
            sort: title,
            tags: identity.map(|i| i.tags.clone()).unwrap_or_default(),
            serial: g.serial.clone(),
            discs: self.groups.get(&g.id).map_or_else(
                || vec![g.id.clone()],
                |d| d.discs.iter().map(|d| d.id.clone()).collect(),
            ),
            error: g.error.clone(),
            size: g.files.iter().map(|f| f.size).sum(),
            played: None,
            here: true,
            server: None,
        }
    }

    /// Adds what the server has: a game on both is played from here.
    fn add_remote(&mut self, remote: &Remote) {
        for g in &remote.games {
            if g.discs.first().is_some_and(|first| first.id != g.id) {
                continue;
            }
            let ours = self
                .entries
                .iter_mut()
                .find(|e| e.console == g.console && e.serial.is_some() && e.serial == g.serial);
            if let Some(e) = ours {
                e.server.get_or_insert_with(|| g.id.clone());
                continue;
            }
            let id = |id: &str| format!("{PREFIX}{id}");
            self.entries.push(Entry {
                id: id(&g.id),
                key: g.serial.clone().unwrap_or_else(|| g.id.clone()),
                console: g.console,
                title: shown_title(&g.title),
                sort: g.title.clone(),
                tags: g.tags.clone(),
                serial: g.serial.clone(),
                discs: if g.discs.is_empty() {
                    vec![id(&g.id)]
                } else {
                    g.discs.iter().map(|d| id(&d.id)).collect()
                },
                error: g.error.clone(),
                size: g.size,
                played: None,
                here: false,
                server: Some(g.id.clone()),
            });
        }
        for b in &remote.bioses {
            if !self.bioses.iter().any(|o| o.id == b.id) {
                self.bioses.push(remote_bios(b));
            }
        }
    }

    /// The server's id of a disc: its own, or that of its copy there (the
    /// same serial).
    pub fn on_server(&self, disc: &str) -> Option<String> {
        if let Some(id) = server::id_of(disc) {
            return Some(id.to_owned());
        }
        let g = self.library.game(disc)?;
        let there = self.remote.games.iter();
        there
            .filter(|r| r.console == g.console && r.error.is_none())
            .find(|r| r.serial.is_some() && r.serial == g.serial)
            .map(|r| r.id.clone())
    }

    /// The BIOSes a room's game may use: the server's.
    pub fn bios_on_server(&self, id: &str) -> bool {
        self.remote.bioses.iter().any(|b| b.id == id)
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn find(&self, id: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.id == id)
    }

    fn bios_entry(&self, b: &Bios) -> BiosEntry {
        let (model, loaded) = names::bios_model(self.dats.get(b.console), &b.sha1);
        BiosEntry {
            id: b.id.clone(),
            console: b.console,
            name: match (&b.variant, &model) {
                (Some(v), _) => (*v).to_owned(),
                (None, Some((m, _))) => m.clone(),
                (None, None) => format!("Version {}", b.version.as_deref().unwrap_or("unknown")),
            },
            region: b.region.to_owned(),
            version: b.version.clone(),
            date: b.date.clone(),
            file: b.path.display().to_string(),
            verified: loaded.then_some(model.is_some()),
            open_source: b.open_source(),
            here: true,
        }
    }

    /// The BIOS for a game: the one chosen, else the best of its region: a
    /// console's before an open-source one, a verified one before others,
    /// the newest, one that is here.
    pub fn bios_for(&self, e: &Entry, chosen: Option<&str>) -> Option<&BiosEntry> {
        self.bios_among(e, chosen, |_| true)
    }

    pub fn bios_among(
        &self,
        e: &Entry,
        chosen: Option<&str>,
        among: impl Fn(&BiosEntry) -> bool,
    ) -> Option<&BiosEntry> {
        let of_console = || self.bioses.iter().filter(|b| b.console == e.console && among(b));
        if let Some(b) = chosen.and_then(|id| of_console().find(|b| b.id == id)) {
            return Some(b);
        }
        let region = region(&e.tags, e.serial.as_deref());
        of_console().max_by_key(|b| {
            (
                region.is_none_or(|r| r == b.region) || b.region == "any",
                !b.open_source,
                region.is_some_and(|r| r == b.region),
                b.verified == Some(true),
                b.date.clone(),
                b.here,
            )
        })
    }
}

fn remote_bios(b: &RemoteBios) -> BiosEntry {
    BiosEntry {
        id: b.id.clone(),
        console: b.console,
        name: match (&b.variant, &b.model) {
            (Some(n), _) | (None, Some(n)) => n.clone(),
            (None, None) => format!("Version {}", b.version.as_deref().unwrap_or("unknown")),
        },
        region: b.region.clone(),
        version: b.version.clone(),
        date: b.date.clone(),
        file: String::new(),
        verified: b.verified,
        open_source: b.variant.as_deref().is_some_and(|v| v.starts_with("Open")),
        here: false,
    }
}

impl App {
    /// Looks through the directories again, in the background; ends with
    /// `Event::Library`. What the internet has comes after, when it may be
    /// asked and changed.
    pub fn rescan(self: &Arc<Self>) {
        let app = self.clone();
        self.runtime.spawn(async move {
            app.tell(Event::Scanning { on: true });
            let catalog = app.catalog();
            let dats = Arc::new(dat::load(&catalog.dat_dir()).await);
            // What is here at once, then with the server's.
            let mut remote = Arc::new(Remote::default());
            app.scan_with(dats.clone(), remote.clone()).await;
            if let Some(r) = app.list_remote().await {
                remote = Arc::new(r);
                app.scan_with(dats, remote.clone()).await;
            }
            if catalog.online {
                let mut changed = dat::refresh(&catalog.http, &catalog.dat_dir(), false).await;
                changed |= codes::refresh(&catalog).await;
                changed |= openbios::refresh(&catalog.http, &catalog.cache.join("openbios")).await;
                if changed {
                    let dats = Arc::new(dat::load(&catalog.dat_dir()).await);
                    app.scan_with(dats, remote).await;
                }
            }
            app.tell(Event::Scanning { on: false });
        });
    }

    async fn scan_with(self: &Arc<Self>, dats: Arc<AllDats>, remote: Arc<Remote>) {
        let catalog = self.catalog();
        let settings = self.settings();
        let known = tokio::task::spawn_blocking(move || {
            let open = catalog.cache.join("openbios");
            // Any directory may hold both consoles' games.
            let roots = [(Console::Ps1, "ps1"), (Console::Ps2, "ps2")].map(|(console, sub)| {
                let mut bios = settings.bioses.clone();
                let own = open.join(sub);
                if own.is_dir() {
                    bios.push(own);
                }
                Root {
                    console,
                    bios,
                    games: settings.games.clone(),
                }
            });
            let mut library = scan::scan(&roots, &catalog.cache.join("zip-index"), &dats);
            library.games.retain(|g| !g.other_console);
            // Unreadable by either: listed once.
            let mut seen = HashSet::new();
            let refused = |g: &Game| g.error.is_some() || g.files.is_empty();
            library.games.retain(|g| {
                !refused(g) || seen.insert(g.files.first().map_or_else(|| g.rel.clone().into(), |f| f.path.clone()))
            });
            let codes = Arc::new(CodeDb::load(&catalog));
            Known::new(library, dats, codes, remote)
        })
        .await;
        match known {
            Ok(k) => {
                *lock(&self.library) = Arc::new(k);
                // Names may be known now that were not: covers too.
                lock(&self.covers).asked.clear();
                self.tell(Event::Library);
            }
            Err(e) => self.problem(format!("Looking through the library failed: {e}")),
        }
    }

    /// The games, in order.
    pub fn games(&self) -> Vec<Entry> {
        let mut games = self.known().entries.clone();
        let own = self.settings().own;
        for g in &mut games {
            g.played = own.get(&g.key).and_then(|o| o.played);
        }
        games
    }

    pub fn game(&self, id: &str) -> Option<Entry> {
        self.known().find(id).cloned()
    }

    pub fn bioses(&self) -> Vec<BiosEntry> {
        self.known().bioses.clone()
    }

    /// The BIOS a game is played with.
    pub fn bios_of(&self, id: &str) -> Option<BiosEntry> {
        let known = self.known();
        let e = known.find(id)?;
        let own = self.settings().own.get(&e.key).and_then(|o| o.bios.clone());
        known.bios_for(e, own.as_deref()).cloned()
    }

    /// A game's cover, if it is here; else it is looked for, and
    /// `Event::Cover` tells.
    pub fn cover(self: &Arc<Self>, id: &str) {
        if let Some(remote) = server::id_of(id) {
            if lock(&self.covers).asked.insert(id.to_owned()) {
                let (app, id, remote) = (self.clone(), id.to_owned(), remote.to_owned());
                self.runtime.spawn(async move {
                    static AT_ONCE: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(6);
                    let Ok(_turn) = AT_ONCE.acquire().await else { return };
                    if let Some(path) = app.remote_cover(&remote).await {
                        app.tell(Event::Cover { id, path });
                    }
                });
            }
            return;
        }
        let known = self.known();
        let (Some(game), Some(name)) = (
            known.library.game(id),
            known.identities.get(id).and_then(|i| i.name.clone()),
        ) else {
            return;
        };
        if !lock(&self.covers).asked.insert(id.to_owned()) {
            return;
        }
        let (app, id, console) = (self.clone(), id.to_owned(), game.console);
        let pinned = game.overrides.as_ref().and_then(|o| o.thumbnails_name());
        self.runtime.spawn(async move {
            // A few at a time: the sites serve everyone.
            static AT_ONCE: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(6);
            let Ok(_turn) = AT_ONCE.acquire().await else { return };
            let found = artwork::image(
                &app.catalog(),
                &known.dats,
                console,
                &name,
                pinned.as_deref(),
                ImageKind::Boxart,
            )
            .await;
            if let Some(path) = found {
                app.tell(Event::Cover { id, path });
            }
        });
    }

    /// A game's codes. Blocking (it may read its disc).
    pub(crate) fn file_codes(&self, id: &str) -> GameCodes {
        if let Some(id) = server::id_of(id) {
            return self.remote_codes(id).unwrap_or_else(|e| {
                tracing::warn!(error = format!("{e:#}"), "reading a game's codes failed");
                GameCodes::default()
            });
        }
        let known = self.known();
        match known.library.game(id) {
            Some(g) => self.runtime.block_on(codes::for_game(&known.codes, g)),
            None => GameCodes::default(),
        }
    }

    /// A game's codes, as listed. Blocking.
    pub fn codes(&self, id: &str) -> CodeList {
        let codes = self.file_codes(id);
        let list = |prefix: &str, codes: &[texel_ps1::cheats::file::FileCode]| {
            codes
                .iter()
                .map(|c| {
                    let (group, name) = c.name.rsplit_once('\\').unwrap_or(("", &c.name));
                    Code {
                        id: format!("{prefix}{}", c.name),
                        name: name.to_owned(),
                        group: group.replace('\\', " – "),
                        description: c.description.clone(),
                        author: c.author.clone(),
                        options: c.options.clone(),
                        range: c.range,
                        why_not: why_not(c),
                    }
                })
                .collect()
        };
        CodeList {
            patches: list("p:", &codes.patches),
            cheats: list("c:", &codes.cheats),
        }
    }

    /// The directory of a game's files, to show it.
    pub fn directory(&self, id: &str) -> Option<PathBuf> {
        let known = self.known();
        let file = known.library.game(id)?.files.first()?.path.clone();
        file.parent().map(PathBuf::from)
    }
}

/// Why a code cannot run here.
pub(crate) fn why_not(c: &texel_ps1::cheats::file::FileCode) -> Option<String> {
    if c.kind != "Gameshark" {
        return Some(format!("{} codes are not supported", c.kind));
    }
    match c.overrides.ram_mib {
        Some(n) if n > 8 => Some(format!("It needs {n} MiB of memory: 8 at most here")),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn articles_come_first_when_shown() {
        assert_eq!(shown_title("Sims, The - Bustin' Out"), "The Sims - Bustin' Out");
        assert_eq!(shown_title("Sims, The"), "The Sims");
        assert_eq!(shown_title("Ombre, L'"), "L'Ombre");
        assert_eq!(shown_title("Me, Myself and I"), "Me, Myself and I");
        assert_eq!(shown_title("Jak II - Renegade"), "Jak II - Renegade");
    }

    #[test]
    fn regions_come_from_tags_then_serials() {
        let tags = |t: &[&str]| t.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(region(&tags(&["Europe, Australia", "En,Fr"]), None), Some("PAL"));
        assert_eq!(region(&tags(&["USA"]), Some("SLES-1")), Some("NTSC-U"));
        assert_eq!(region(&[], Some("SCPS-10001")), Some("NTSC-J"));
        assert_eq!(region(&[], Some("XX")), None);
    }

    #[test]
    fn a_library_without_names_lists_its_files() {
        let dir = tempfile::tempdir().unwrap();
        let games = dir.path().join("Some Game");
        std::fs::create_dir_all(&games).unwrap();
        // A readable image of nothing: listed once, with why.
        std::fs::write(games.join("disc.iso"), vec![0; 2048 * 32]).unwrap();
        let places = crate::Places {
            config: dir.path().join("config"),
            data: dir.path().join("data"),
            cache: dir.path().join("cache"),
        };
        let (to, from) = std::sync::mpsc::channel();
        let app = App::new(places, move |e| {
            let _ = to.send(e);
        })
        .unwrap();
        app.change(|s| {
            s.online = false;
            s.games.push(dir.path().to_owned());
        });
        while !matches!(from.recv().unwrap(), Event::Scanning { on: false }) {}
        let games = app.games();
        assert_eq!(games.len(), 1, "{games:?}");
        assert_eq!(games[0].title, "Some Game");
        assert!(games[0].error.is_some());
        assert!(app.bios_of(&games[0].id).is_none());
    }
}
