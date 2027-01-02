//! The library: the games and BIOSes in the directories chosen, named and
//! grouped as the web app does, their covers and codes.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use texel_library::artwork::{self, ImageKind};
use texel_library::cartridge::Titles;
use texel_library::codes::{CodeDb, GameCodes};
use texel_library::dat::{self, AllDats};
use texel_library::details::Details;
use texel_library::names::{self, DiscGroup, Identity};
use texel_library::overrides::Overrides;
use texel_library::platform::Platform;
use texel_library::scan::{self, Bios, Console, Firmware, Game, Library, Root};
use texel_library::seen::Seen;
use texel_library::verify::FileCheck;
use texel_library::words::{self, BiosFacts, Dump, Tags};
use texel_library::{codes, openbios, preview};

use crate::about::Hashes;
use crate::cartridges;
use crate::server::{self, PREFIX, Remote, RemoteBios, RemoteFirmware, RemoteGame};
use crate::{App, Event, lock};

/// What a look through the directories found.
#[derive(Default)]
pub(crate) struct Known {
    pub library: Arc<Library>,
    pub dats: Arc<AllDats>,
    pub codes: Arc<CodeDb>,
    /// By game.
    identities: HashMap<String, Identity>,
    groups: HashMap<String, DiscGroup>,
    entries: Vec<Entry>,
    /// The cartridges' other versions, which the lists do not show.
    versions: Vec<Entry>,
    /// Those here, then the server's others.
    bioses: Vec<BiosEntry>,
    firmware: Vec<FirmwareEntry>,
    /// What the server has.
    pub remote: Arc<Remote>,
}

/// A game, as listed: its first disc, when it has several.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub id: String,
    /// What its saves and settings are kept under: its serial, which stays
    /// when its files move, or what a cartridge holds; else its id.
    pub key: String,
    pub console: Platform,
    pub title: String,
    /// What the list is sorted by ("Sims, The": under S).
    pub sort: String,
    /// Region, languages, revision...
    pub tags: Vec<String>,
    /// The same, sorted out.
    #[serde(flatten)]
    pub told: Tags,
    /// Redump's name for it.
    pub name: Option<String>,
    pub serial: Option<String>,
    /// All its discs' ids, in order.
    pub discs: Vec<String>,
    /// Their numbers, and those of its others, which are not here.
    pub numbers: Vec<u32>,
    pub missing: Vec<u32>,
    /// What checking it against Redump told.
    pub dump: Dump,
    pub details: Option<Details>,
    /// Its description's first sentence.
    pub about: String,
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
    /// Listed apart.
    pub net_yaroze: bool,
    /// A cartridge: its saves are in it, and it needs no BIOS.
    pub cartridge: bool,
    /// A cartridge's versions here, itself included, if there are others.
    pub versions: Vec<Version>,
    /// Who made a Net Yaroze game, when its file's name says.
    pub author: Option<String>,
}

/// A version of a cartridge game: another region's, a revision...
#[derive(Clone, Debug, Serialize)]
pub struct Version {
    pub id: String,
    pub name: String,
}

impl Version {
    pub(crate) fn new(id: String, tags: &[String]) -> Self {
        let name = if tags.is_empty() {
            "No marks in its name".to_owned()
        } else {
            tags.join(" · ")
        };
        Self { id, name }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BiosEntry {
    /// 16 digits of its SHA-1.
    pub id: String,
    pub console: Console,
    /// The consoles it is from, or what else it is.
    pub name: String,
    /// The developers' consoles it is from too.
    pub debug: Vec<String>,
    /// "Console", or another kind: "PSP", "OpenBIOS"...
    pub kind: &'static str,
    pub region: String,
    /// The region, in words.
    pub region_name: &'static str,
    pub version: Option<String>,
    pub date: Option<String>,
    pub file: String,
    pub sha1: String,
    /// A dump known to be good, and who lists it.
    pub verified: Option<bool>,
    pub verified_by: Option<String>,
    pub open_source: bool,
    /// The source it was built from, when known: where to see it.
    pub commit: Option<String>,
    pub commit_url: Option<String>,
    pub here: bool,
    /// The one its region's games are played with, unless told otherwise.
    pub preferred: bool,
    /// Games in the library it boots.
    pub games: usize,
    /// What is worth knowing about it.
    pub description: String,
}

/// PS2 firmware found with the BIOSes: listed only.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FirmwareEntry {
    /// Its kind's title: "DVD player"...
    pub kind: &'static str,
    pub name: String,
    pub file: String,
    pub sha1: String,
    pub version: String,
    pub date: Option<String>,
    pub verified: Option<bool>,
    pub note: &'static str,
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
    /// No more than its catalogue's facts is known of it.
    pub(crate) fn undescribed(&self) -> bool {
        let no_words = |d: &Details| self.cartridge && d.summary.is_none();
        self.details.as_ref().is_none_or(no_words)
    }

    /// With what was found of it since the library was looked through.
    fn describe(&mut self, found: &HashMap<String, Details>) {
        if self.undescribed()
            && let Some(d) = found.get(&self.id).cloned()
        {
            let d = match self.details.take() {
                Some(facts) => d.or(facts),
                None => d,
            };
            self.about = about(Some(&d));
            self.details = Some(d);
        }
    }

    /// A console without a disc: its memory cards are chosen as a game's.
    pub fn console(console: Console) -> Self {
        Self {
            title: console.name().to_owned(),
            ..Self::of_room(
                console,
                match console {
                    Console::Ps1 => "console-ps1",
                    Console::Ps2 => "console-ps2",
                },
            )
        }
    }

    /// A room's game that the library does not list.
    pub(crate) fn of_room(console: impl Into<Platform>, disc: &str) -> Self {
        let console = console.into();
        Self {
            id: disc.to_owned(),
            key: disc.to_owned(),
            console,
            title: String::new(),
            sort: String::new(),
            tags: Vec::new(),
            told: Tags::default(),
            name: None,
            serial: None,
            discs: vec![disc.to_owned()],
            numbers: Vec::new(),
            missing: Vec::new(),
            dump: Dump::Unchecked,
            details: None,
            about: String::new(),
            error: None,
            size: 0,
            played: None,
            here: false,
            server: None,
            net_yaroze: false,
            cartridge: console.is_cartridge(),
            versions: Vec::new(),
            author: None,
        }
    }
}

impl Known {
    fn new(
        library: Arc<Library>,
        dats: Arc<AllDats>,
        codes: Arc<CodeDb>,
        remote: Arc<Remote>,
        hashes: &Hashes,
    ) -> Self {
        let mut identities: HashMap<String, Identity> = HashMap::new();
        for g in &library.games {
            // (Files not checked: names come from serials and sizes.)
            identities.insert(g.id.clone(), names::identify(dats.get(g.console), g, |f| hashes.of(f)));
        }
        let groups = names::disc_groups(&dats, &library, |g| identities.get(&g.id).and_then(|i| i.name.clone()));
        let mut known = Self {
            library,
            dats,
            codes,
            identities,
            groups,
            entries: Vec::new(),
            versions: Vec::new(),
            bioses: Vec::new(),
            firmware: Vec::new(),
            remote: remote.clone(),
        };
        known.entries = known
            .library
            .games
            .iter()
            .filter(|g| !g.console.is_cartridge())
            .filter(|g| {
                known
                    .groups
                    .get(&g.id)
                    .and_then(|d| d.discs.first())
                    .is_none_or(|first| first.id == g.id)
            })
            .filter_map(|g| known.entry(g))
            .collect();
        known.add_cartridges();
        known.bioses = known.library.bios.iter().filter_map(|b| known.bios_entry(b)).collect();
        known.firmware = known.library.firmware.iter().map(|f| known.firmware_entry(f)).collect();
        known.add_remote(&remote);
        known.entries.sort_by_cached_key(|e| e.sort.to_lowercase());
        known.tell_bioses_apart();
        known
    }

    /// The same, its files' checksums now these.
    pub fn again(&self, hashes: &Hashes) -> Self {
        Self::new(
            self.library.clone(),
            self.dats.clone(),
            self.codes.clone(),
            self.remote.clone(),
            hashes,
        )
    }

    /// Redump's name for a disc here.
    pub fn name_of(&self, id: &str) -> Option<&str> {
        self.identities.get(id)?.name.as_deref()
    }

    /// What a game here is looked up by, if it is: its title, its tags, its
    /// YAML file.
    pub fn sought(&self, id: &str) -> Option<(&str, &[String], Option<&Overrides>)> {
        let (g, i) = (self.library.game(id)?, self.identities.get(id)?);
        g.looked_up(i.name.as_deref())
            .then_some((&i.title, &i.tags, g.overrides.as_ref()))
    }

    pub fn has_sbi(&self, g: &Game) -> bool {
        self.identities
            .get(&g.id)
            .is_some_and(|i| names::sbi(self.dats.get(g.console), g, || i.clone()).is_some())
    }

    /// What the checks told of a game here: of its first disc that is not
    /// as it should be.
    fn dump(&self, discs: &[String]) -> Dump {
        discs
            .iter()
            .filter_map(|id| Some((self.library.game(id)?, self.identities.get(id)?)))
            .map(|(g, i)| Dump::new(g.error.as_deref(), i.verified, i.name.is_some(), Dump::Unchecked))
            .find(|d| *d != Dump::Verified)
            .unwrap_or(Dump::Verified)
    }

    /// In the order they are listed; each region's best; what to say of
    /// each.
    fn tell_bioses_apart(&mut self) {
        const KINDS: [&str; 5] = ["Console", "PSP", "OpenBIOS", "OpenPS2BIOS", "Other"];
        const REGIONS: [&str; 7] = ["NTSC-U", "PAL", "NTSC-J", "NTSC-Asia", "NTSC-China", "any", "unknown"];
        let at = |list: &[&str], x: &str| list.iter().position(|y| *y == x).unwrap_or(list.len());
        self.bioses.sort_by_cached_key(|b| {
            let date = b.date.clone().unwrap_or_default();
            (at(&KINDS, b.kind), at(&REGIONS, &b.region), date, b.file.clone())
        });
        let mut best: HashMap<(Console, &str), &BiosEntry> = HashMap::new();
        for b in &self.bioses {
            let kept = best.entry((b.console, &b.region)).or_insert(b);
            if b.rank() > kept.rank() {
                *kept = b;
            }
        }
        let best: HashSet<(Console, String)> = best.into_values().map(|b| (b.console, b.id.clone())).collect();
        for b in &mut self.bioses {
            b.preferred = b.region != "unknown" && best.contains(&(b.console, b.id.clone()));
            let of_console = self.entries.iter().filter(|e| e.console == b.console);
            b.games = of_console
                .filter(|e| b.region == "any" || region(&e.tags, e.serial.as_deref()) == Some(&b.region))
                .count();
            let retail: Vec<String> = b.name.split(", ").map(str::to_owned).collect();
            b.description = words::describe_bios(
                b.console == Console::Ps2,
                &BiosFacts {
                    sha1: &b.sha1,
                    region: &b.region,
                    version: b.version.as_deref(),
                    variant: (b.kind != "Console").then_some(&b.name),
                    retail: &retail,
                    verified: b.verified,
                    verified_by: b.verified_by.as_deref(),
                    preferred: b.preferred,
                },
            );
        }
    }

    pub fn firmware(&self) -> &[FirmwareEntry] {
        &self.firmware
    }

    fn firmware_entry(&self, f: &Firmware) -> FirmwareEntry {
        let (model, loaded) = names::bios_model(self.dats.get(Console::Ps2), &f.sha1);
        firmware(RemoteFirmware {
            kind: f.kind.as_str().to_owned(),
            file: f.file.clone(),
            sha1: f.sha1.clone(),
            version: f.version.clone(),
            date: f.date.clone(),
            verified: loaded.then_some(model.is_some()),
            model: model.map(|(m, _)| m),
        })
    }

    /// (None: of a console without an emulator, which its folders cannot
    /// be of.)
    fn entry(&self, g: &Game) -> Option<Entry> {
        let console = g.console;
        if console.console().is_none() && texel_player::cartridges(console).is_none() {
            return None;
        }
        let identity = self.identities.get(&g.id);
        let title = identity.map_or_else(|| g.fallback_title(), |i| i.title.clone());
        let tags = identity.map(|i| i.tags.clone()).unwrap_or_default();
        let group = self.groups.get(&g.id);
        let discs = group.map_or_else(
            || vec![g.id.clone()],
            |d| d.discs.iter().map(|d| d.id.clone()).collect(),
        );
        Some(Entry {
            id: g.id.clone(),
            key: cartridges::key_of(g)
                .or_else(|| g.serial.clone())
                .unwrap_or_else(|| g.id.clone()),
            console,
            title: shown_title(&title),
            sort: title,
            told: words::tags(&tags),
            tags,
            name: identity.and_then(|i| i.name.clone()),
            serial: g.serial.clone(),
            dump: self.dump(&discs),
            discs,
            numbers: group
                .map(|d| d.discs.iter().map(|d| d.number).collect())
                .unwrap_or_default(),
            missing: group.map(|d| d.missing.clone()).unwrap_or_default(),
            details: None,
            about: String::new(),
            error: g.error.clone(),
            size: g.files.iter().map(|f| f.size).sum(),
            played: None,
            here: true,
            server: None,
            net_yaroze: g.net_yaroze,
            cartridge: console.is_cartridge(),
            versions: Vec::new(),
            author: identity.and_then(|i| i.author.clone()),
        })
    }

    /// A title each, with its versions.
    fn add_cartridges(&mut self) {
        let titles = Titles::new(&self.library, &self.dats);
        for t in cartridges::played().flat_map(|p| titles.of(p)) {
            let all = t.versions.iter().filter_map(|id| self.library.game(id));
            let mut all: Vec<Entry> = all.filter_map(|g| self.entry(g)).collect();
            let list: Vec<Version> = all.iter().map(|e| Version::new(e.id.clone(), &e.tags)).collect();
            for e in &mut all {
                e.about = about(t.details.as_ref());
                e.details.clone_from(&t.details);
                if list.len() > 1 {
                    e.versions.clone_from(&list);
                }
            }
            let mut all = all.into_iter();
            if let Some(mut first) = all.next() {
                first.told.regions.clone_from(&t.regions);
                self.entries.push(first);
            }
            self.versions.extend(all);
        }
    }

    /// A cartridge of the server's.
    pub fn remote_cartridge(&self, g: &RemoteGame, details: Option<Details>, files: &[FileCheck]) -> Entry {
        let details = g.details.clone().or(details);
        // (Its checksum, by its name in No-Intro's list, when the server
        // does not say.)
        let listed = || {
            let rom = self.dats.get(g.console).game(g.name.as_deref()?)?.roms.first()?;
            Some(cartridges::rom_key(rom.crc?, rom.size))
        };
        let key = cartridges::key_in(files).or_else(listed);
        let id = format!("{PREFIX}{}", g.id);
        let mut told = words::tags(&g.tags);
        if !g.regions.is_empty() {
            told.regions.clone_from(&g.regions);
        }
        Entry {
            key: key.unwrap_or_else(|| g.id.clone()),
            title: shown_title(&g.title),
            sort: g.title.clone(),
            tags: g.tags.clone(),
            told,
            name: g.name.clone(),
            dump: Dump::new(g.error.as_deref(), g.verified, g.name.is_some(), Dump::Unchecked),
            about: about(details.as_ref()),
            details,
            error: g.error.clone(),
            size: files.first().map_or(g.size, |f| f.size),
            server: Some(g.id.clone()),
            ..Entry::of_room(g.console, &id)
        }
    }

    /// The game of this cartridge (`cartridges::rom_key`).
    pub fn cartridge(&self, key: &str) -> Option<&Entry> {
        self.entries
            .iter()
            .chain(&self.versions)
            .find(|e| e.cartridge && e.key == key)
    }

    /// Those of the server's that are not here; what is saved in those that
    /// are is kept there too.
    fn add_remote_cartridges(&mut self, remote: &Remote) {
        if remote.cartridges {
            for e in self
                .entries
                .iter_mut()
                .chain(&mut self.versions)
                .filter(|e| e.cartridge)
            {
                e.server = Some(e.key.clone());
            }
        }
        let here: HashSet<(Platform, String)> = self
            .entries
            .iter()
            .chain(&self.versions)
            .filter(|e| e.cartridge)
            .flat_map(|e| {
                // (A server without No-Intro's list names none.)
                let as_listed = format!("{} {:?}", e.sort, e.tags);
                [e.name.clone(), Some(as_listed)]
                    .into_iter()
                    .flatten()
                    .map(|n| (e.console, n))
            })
            .collect();
        for g in remote.games.iter().filter(|g| g.console.is_cartridge()) {
            let name = g.name.clone().unwrap_or_else(|| format!("{} {:?}", g.title, g.tags));
            if !here.contains(&(g.console, name)) {
                let e = self.remote_cartridge(g, None, &[]);
                self.entries.push(e);
            }
        }
    }

    /// Adds what the server has: a game on both is played from here.
    fn add_remote(&mut self, remote: &Remote) {
        self.add_remote_cartridges(remote);
        for g in remote.games.iter().filter(|g| !g.console.is_cartridge()) {
            if g.discs.first().is_some_and(|first| first.id != g.id) {
                continue;
            }
            let ours = self
                .entries
                .iter_mut()
                .find(|e| e.console == g.console && e.serial.is_some() && e.serial == g.serial);
            if let Some(e) = ours {
                e.server.get_or_insert_with(|| g.id.clone());
                if e.details.is_none() {
                    e.about = about(g.details.as_ref());
                    e.details.clone_from(&g.details);
                }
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
                told: words::tags(&g.tags),
                name: g.name.clone(),
                numbers: g.discs.iter().map(|d| d.number).collect(),
                missing: g.missing_discs.clone(),
                dump: Dump::new(g.error.as_deref(), g.verified, g.name.is_some(), Dump::Pending),
                about: about(g.details.as_ref()),
                details: g.details.clone(),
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
                net_yaroze: g.net_yaroze,
                cartridge: false,
                versions: Vec::new(),
                author: g.author.clone(),
            });
        }
        for b in &remote.bioses {
            if !self.bioses.iter().any(|o| o.id == b.id) {
                self.bioses.push(remote_bios(b));
            }
        }
        for f in &remote.firmware {
            if !self.firmware.iter().any(|o| o.sha1 == f.sha1) {
                self.firmware.push(firmware(f.clone()));
            }
        }
        self.firmware
            .sort_by(|a, b| (a.kind, &a.date, &a.file).cmp(&(b.kind, &b.date, &b.file)));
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
            .filter(|r| g.console == r.console && r.error.is_none())
            .find(|r| r.serial.is_some() && r.serial == g.serial)
            .map(|r| r.id.clone())
    }

    /// The BIOSes a room's game may use: the server's.
    pub fn bios_on_server(&self, id: &str) -> bool {
        self.remote.bioses.iter().any(|b| b.id == id) || (id == texel_player::ADVANCE_BIOS && self.remote.advance_bios)
    }

    pub fn bios(&self, id: &str) -> Option<&BiosEntry> {
        self.bioses.iter().find(|b| b.id == id)
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn find(&self, id: &str) -> Option<&Entry> {
        self.entries.iter().chain(&self.versions).find(|e| e.id == id)
    }

    fn bios_entry(&self, b: &Bios) -> Option<BiosEntry> {
        let console = b.console.console()?;
        let (model, loaded) = names::bios_model(self.dats.get(b.console), &b.sha1);
        let mut e = remote_bios(&RemoteBios {
            id: b.id.clone(),
            console,
            version: b.version.clone(),
            date: b.date.clone(),
            region: b.region.to_string(),
            // (No list of checksums can vouch for one built from source.)
            verified: (loaded && !b.open_source()).then_some(model.is_some()),
            verified_by: model.as_ref().map(|(_, by)| (*by).to_owned()),
            model: model.map(|(m, _)| m),
            variant: b.variant.as_deref().map(str::to_owned),
            file: b.file.clone(),
            sha1: b.sha1.clone(),
            commit: b.commit.clone(),
        });
        e.file = b.path.display().to_string();
        e.here = true;
        Some(e)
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
        let of_console = || self.bioses.iter().filter(|b| e.console == b.console && among(b));
        if let Some(b) = chosen.and_then(|id| of_console().find(|b| b.id == id)) {
            return Some(b);
        }
        let region = region(&e.tags, e.serial.as_deref());
        of_console().max_by_key(|b| {
            (
                region.is_none_or(|r| r == b.region) || b.region == "any",
                !b.open_source,
                region.is_some_and(|r| r == b.region),
                b.rank(),
            )
        })
    }
}

impl BiosEntry {
    /// The best of a region has the highest: a dump known to be good, the
    /// newest, one that is here.
    fn rank(&self) -> (bool, bool, Option<&str>, bool) {
        (
            !self.open_source,
            self.verified == Some(true),
            self.date.as_deref(),
            self.here,
        )
    }
}

fn remote_bios(b: &RemoteBios) -> BiosEntry {
    let (retail, debug) = words::bios_models(b.model.as_deref());
    let kind = match b.variant.as_deref() {
        None => "Console",
        Some("OpenBIOS") => "OpenBIOS",
        Some("OpenPS2BIOS") => "OpenPS2BIOS",
        Some(v) if v.starts_with("PSP") => "PSP",
        Some(_) => "Other",
    };
    let source = match kind {
        "OpenBIOS" => Some("https://github.com/grumpycoders/pcsx-redux/commit/"),
        "OpenPS2BIOS" => Some("https://github.com/TamaribaEmu/OpenPS2BIOS/commit/"),
        _ => None,
    };
    let commit = b.commit.clone().filter(|c| c.bytes().all(|b| b.is_ascii_hexdigit()));
    BiosEntry {
        id: b.id.clone(),
        console: b.console,
        name: match &b.variant {
            Some(v) => v.clone(),
            None if !retail.is_empty() => retail.join(", "),
            None if !b.file.is_empty() => words::bios_file_name(&b.file).to_owned(),
            None => format!("Version {}", b.version.as_deref().unwrap_or("unknown")),
        },
        debug,
        kind,
        region: b.region.clone(),
        region_name: words::region_name(&b.region),
        version: b.version.clone(),
        date: b.date.as_deref().map(words::bios_date),
        file: b.file.clone(),
        sha1: b.sha1.clone(),
        verified: b.verified,
        verified_by: b.verified_by.clone(),
        open_source: b.variant.as_deref().is_some_and(|v| v.starts_with("Open")),
        commit_url: source.zip(commit.as_ref()).map(|(s, c)| format!("{s}{c}")),
        commit,
        // (Once all are known: `tell_bioses_apart`.)
        here: false,
        preferred: false,
        games: 0,
        description: String::new(),
    }
}

fn firmware(f: RemoteFirmware) -> FirmwareEntry {
    let (kind, name, note) = words::firmware(&f.kind);
    FirmwareEntry {
        kind,
        name: f.model.unwrap_or_else(|| format!("{name} {}", f.version)),
        file: f.file,
        sha1: f.sha1,
        version: f.version,
        date: f.date.as_deref().map(words::bios_date),
        verified: f.verified,
        note,
    }
}

/// A description in a sentence.
fn about(d: Option<&Details>) -> String {
    let Some(d) = d else { return String::new() };
    if let Some(s) = &d.summary {
        return words::first_sentence(s).to_owned();
    }
    let mut c = d.tagline.as_deref().unwrap_or_default().chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).chain(['.']).collect())
        .unwrap_or_default()
}

impl App {
    /// Looks through the directories again, in the background; ends with
    /// `Event::Library`. What the internet has comes after, when it may be
    /// asked and changed.
    pub fn rescan(self: &Arc<Self>) {
        let app = self.clone();
        self.runtime.spawn(async move {
            app.scanning(true, (0, 0));
            let catalog = app.catalog();
            let played: Vec<Platform> = cartridges::played().collect();
            let dats = Arc::new(dat::load(&catalog.dat_dir(), &played).await);
            // What is here at once (what was downloaded of the server's
            // too), then with the server's.
            let mut remote = Arc::new(app.kept_remote().unwrap_or_default());
            app.scan_with(dats.clone(), remote.clone()).await;
            app.fetch_details();
            if let Some(r) = app.list_remote().await {
                remote = Arc::new(r);
                app.scan_with(dats, remote.clone()).await;
                app.fetch_details();
                app.resume_downloads();
            }
            if catalog.online {
                let mut changed = dat::refresh(&catalog.http, &catalog.dat_dir(), &played, false).await;
                changed |= codes::refresh(&catalog).await;
                changed |= openbios::refresh(&catalog.http, &catalog.cache.join("openbios")).await;
                if changed {
                    let dats = Arc::new(dat::load(&catalog.dat_dir(), &played).await);
                    app.scan_with(dats, remote).await;
                    app.fetch_details();
                }
            }
            app.scanning(false, (0, 0));
        });
    }

    fn scanning(&self, on: bool, (read, all): (usize, usize)) {
        self.tell(Event::Scanning { on, read, all });
    }

    async fn scan_with(self: &Arc<Self>, dats: Arc<AllDats>, remote: Arc<Remote>) {
        let catalog = self.catalog();
        let settings = self.settings();
        let hashes = lock(&self.checks).hashes.clone();
        let seen = Arc::new(Seen::load(&catalog.cache.join("seen.json")));
        let watched = seen.clone();
        let mut known = tokio::task::spawn_blocking(move || {
            let open = catalog.cache.join("openbios");
            // Any directory may hold any console's games.
            let roots: Vec<Root> = cartridges::played()
                .map(|console| {
                    let mut bios = Vec::new();
                    if console == Platform::Snes {
                        // (Its games' chips' programs.)
                        bios.clone_from(&settings.bioses);
                    }
                    if console.console().is_some() || console == Platform::Gba {
                        bios.clone_from(&settings.bioses);
                        bios.extend(Some(open.join(console.key())).filter(|own| own.is_dir()));
                    }
                    Root {
                        console,
                        bios,
                        games: settings.games.clone(),
                    }
                })
                .collect();
            let mut library = scan::scan(&roots, &catalog.cache.join("zip-index"), &dats, &seen);
            library
                .games
                .retain(|g| !g.other_console && (!g.console.is_cartridge() || cartridges::is_rom(g)));
            // (A cartridge console's BIOS or its games' chips' programs: no
            // disc's.)
            library.games.retain(|g| {
                !g.files
                    .first()
                    .is_some_and(|f| texel_library::cartridge::is_bios(&f.name))
            });
            // Unreadable by either: listed once.
            let mut seen = HashSet::new();
            let refused = |g: &Game| g.error.is_some() || g.files.is_empty();
            library.games.retain(|g| {
                !refused(g) || seen.insert(g.files.first().map_or_else(|| g.rel.clone().into(), |f| f.path.clone()))
            });
            let codes = Arc::new(CodeDb::load(&catalog));
            Known::new(Arc::new(library), dats, codes, remote, &hashes)
        });
        // (A look at what was seen before takes a moment: nothing to say.)
        let known = loop {
            match tokio::time::timeout(Duration::from_secs(1), &mut known).await {
                Ok(k) => break k,
                Err(_) => self.scanning(true, watched.progress()),
            }
        };
        match known {
            Ok(k) => {
                self.read_details(&k).await;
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
        let found = lock(&self.details);
        for g in &mut games {
            g.played = own.get(&g.key).and_then(|o| o.played);
            g.describe(&found);
        }
        games
    }

    pub fn game(&self, id: &str) -> Option<Entry> {
        let mut e = self.entry(id)?;
        e.played = self.settings().own.get(&e.key).and_then(|o| o.played);
        e.describe(&lock(&self.details));
        Some(e)
    }

    /// PS2 firmware other than BIOSes.
    pub fn firmware(&self) -> Vec<FirmwareEntry> {
        self.known().firmware().to_vec()
    }

    pub fn bioses(&self) -> Vec<BiosEntry> {
        self.known().bioses.clone()
    }

    /// The BIOS a game is played with.
    pub fn bios_of(&self, id: &str) -> Option<BiosEntry> {
        let known = self.known();
        let e = known.find(id).filter(|e| !e.cartridge)?;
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
        let Some(game) = known.library.game(id) else {
            return;
        };
        let Some(name) = known.identities.get(id).and_then(|i| i.name.clone()) else {
            if game.net_yaroze && lock(&self.covers).asked.insert(id.to_owned()) {
                self.preview(&known, game);
            }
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

    /// A Net Yaroze game's picture, taken from the game if it was not yet
    /// (`texel_library::preview`): `Event::Cover` tells.
    fn preview(self: &Arc<Self>, known: &Known, game: &Game) {
        let ps1 = || known.library.bios.iter().filter(|b| b.console == Console::Ps1);
        let bios = ps1().find(|b| b.open_source()).or_else(|| ps1().next()).cloned();
        let (app, game) = (self.clone(), game.clone());
        self.runtime.spawn(async move {
            let cache = app.catalog().cache;
            if preview::image(&cache, &game).is_none() {
                let Some(bios) = bios else { return };
                // Each takes a processor for seconds.
                static AT_ONCE: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
                let Ok(_turn) = AT_ONCE.acquire().await else { return };
                let (cache, game) = (cache.clone(), game.clone());
                let take = move || preview::take(&cache, &game, || scan::read_bios(&bios));
                if let Ok(Err(e)) = tokio::task::spawn_blocking(take).await {
                    tracing::warn!(error = format!("{e:#}"), "taking a game's picture failed");
                }
            }
            if let Some(path) = preview::image(&cache, &game) {
                app.tell(Event::Cover { id: game.id, path });
            }
        });
    }

    /// A game's codes. Blocking (it may read its disc).
    pub(crate) fn file_codes(&self, id: &str) -> GameCodes {
        if let Some(e) = self.entry(id).filter(|e| e.cartridge) {
            let own = self.settings().own.get(&e.key).map(|o| o.codes.clone());
            return cartridges::typed(&own.unwrap_or_default());
        }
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
        while !matches!(from.recv().unwrap(), Event::Scanning { on: false, .. }) {}
        let games = app.games();
        assert_eq!(games.len(), 1, "{games:?}");
        assert_eq!(games[0].title, "Some Game");
        assert!(games[0].error.is_some());
        assert!(app.bios_of(&games[0].id).is_none());
    }
}
