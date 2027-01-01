//! What is known about the library's games beyond their names: their
//! descriptions, genres and companies (`texel_library::details`, or the
//! server's), and whether their images are what Redump lists
//! (`texel_library::verify`), checked when asked: it reads them whole.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use texel_library::artwork::{self, ImageKind};
use texel_library::details::{self, Details};
use texel_library::scan::{Game, GameFile};
use texel_library::verify::{self, FileCheck};
use texel_library::words::{self, Dump};

use crate::library::{Known, Version};
use crate::server::{self, RemoteDetail};
use crate::{App, Entry, Event, lock};

/// A file's SHA-1, for as long as it stays the same.
#[derive(Clone, Serialize, Deserialize)]
struct Hash {
    size: u64,
    mtime: u64,
    sha1: String,
}

/// The files checked, by path (and what is inside).
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Hashes(HashMap<String, Hash>);

const FILE: &str = "hashes.json";

fn key(f: &GameFile) -> String {
    format!("{}#{}", f.path.display(), f.name)
}

impl Hashes {
    pub fn load(cache: &Path) -> Self {
        let kept = std::fs::read(cache.join(FILE)).ok();
        kept.and_then(|t| serde_json::from_slice(&t).ok()).unwrap_or_default()
    }

    pub fn of(&self, f: &GameFile) -> Option<String> {
        let h = self.0.get(&key(f))?;
        (h.size == f.size && h.mtime == f.mtime).then(|| h.sha1.clone())
    }
}

/// The dumps being checked.
#[derive(Default)]
pub(crate) struct Checks {
    pub hashes: Arc<Hashes>,
    /// Discs to check, by game.
    queue: VecDeque<(String, Vec<String>)>,
    /// The run under way, if any: one stopped sees another's number.
    running: Option<u64>,
    runs: u64,
}

impl Checks {
    /// With the checksums kept from before.
    pub fn kept(cache: &Path) -> Self {
        Self {
            hashes: Arc::new(Hashes::load(cache)),
            ..Self::default()
        }
    }
}

/// How far the checks are.
#[derive(Clone, Debug, Serialize)]
pub struct Checking {
    /// The game being checked (as listed).
    pub id: String,
    pub done: u64,
    pub total: u64,
    /// Games after it.
    pub left: usize,
}

/// A page about a game.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Source {
    pub name: String,
    pub url: String,
}

/// All that is known about a game, for its page.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct About {
    pub details: Option<Details>,
    pub sources: Vec<Source>,
    /// Where its image is: here, or in the server's library.
    pub path: String,
    pub volume_id: Option<String>,
    /// The files of all its discs, checked against Redump.
    pub files: Vec<FileCheck>,
    /// What the checks tell, in words.
    pub explained: String,
    pub redump: &'static str,
    /// Tracks Redump lists that the image has not, or more: said.
    pub count_note: Option<String>,
    /// It has the subchannel data of its LibCrypt protection.
    pub sbi: bool,
    /// Why its YAML file is not used.
    pub overrides_error: Option<String>,
    /// A cartridge's versions, itself included, if there are others.
    pub versions: Vec<Version>,
}

/// `redump`: what to look for there, if it may be there.
fn sources(d: Option<&Details>, redump: Option<&str>, links: &BTreeMap<String, String>) -> Vec<Source> {
    let source = |name: &str, url: &str| Source {
        name: name.to_owned(),
        url: url.to_owned(),
    };
    let mut out = Vec::new();
    if let Some(url) = d.and_then(|d| d.wikipedia_url.as_deref()) {
        out.push(source("Wikipedia", url));
    }
    if let Some(url) = d.and_then(|d| d.igdb_url.as_deref()) {
        out.push(source("IGDB", url));
    }
    if let Some(redump) = redump {
        let search = artwork::encode_path_segment(redump);
        out.push(source(
            "Redump",
            &format!("http://redump.org/discs/quicksearch/{search}/"),
        ));
    }
    out.extend(links.iter().map(|(name, url)| source(name, url)));
    // (The interface opens them: pages only.)
    out.retain(|s| s.url.starts_with("https://") || s.url.starts_with("http://"));
    out
}

fn count_note(listed: Option<usize>, files: usize) -> Option<String> {
    let listed = listed.filter(|n| *n != files)?;
    let s = if files == 1 { "" } else { "s" };
    Some(format!(
        "Redump lists {listed} tracks for this disc; this image has {files} file{s}."
    ))
}

/// What the checks tell of a cartridge.
fn cartridge_explained(e: &Entry) -> String {
    match (e.dump, &e.name) {
        (Dump::Verified, Some(name)) => format!(
            "This copy is the one No-Intro lists as \u{201c}{name}\u{201d}: the same size and checksum. It is complete and \
             unmodified."
        ),
        (Dump::Unchecked | Dump::Pending, _) => {
            "No-Intro's list is not here yet: there is nothing to compare it with.".into()
        }
        _ => "No-Intro's list has nothing with this checksum. It may be homebrew, a translation or another modified \
              copy, or a damaged one. It may still play fine."
            .into(),
    }
}

const NO_INTRO: &str = "No-Intro is a preservation project that catalogues cartridges, with the size and checksums of \
                        each.";

fn is_program(files: &[FileCheck]) -> bool {
    !files.is_empty() && files.iter().all(|f| f.name.to_ascii_lowercase().ends_with(".exe"))
}

impl App {
    /// All that is known about a game. Blocking (the server's: it asks).
    pub fn about(self: &Arc<Self>, id: &str) -> anyhow::Result<About> {
        let known = self.known();
        let entry = self
            .game(id)
            .ok_or_else(|| anyhow::anyhow!("the game is no longer in the library"))?;
        let sold = !entry.net_yaroze || entry.name.is_some();
        let sold = sold && !entry.cartridge;
        let redump = sold.then(|| entry.serial.clone().unwrap_or_else(|| entry.sort.clone()));
        if let Some(remote) = server::id_of(id) {
            let d: RemoteDetail = serde_json::from_slice(&self.runtime.block_on(self.disc_facts(remote))?)?;
            if entry.cartridge {
                let versions = d.versions.iter().filter(|_| d.versions.len() > 1);
                return Ok(About {
                    sources: sources(d.details.as_ref(), None, &d.links),
                    details: d.details,
                    path: d.path,
                    files: d.files,
                    explained: cartridge_explained(&entry),
                    redump: NO_INTRO,
                    versions: versions
                        .map(|v| Version::new(format!("{}{}", server::PREFIX, v.id), &v.tags))
                        .collect(),
                    ..About::default()
                });
            }
            let explained = entry.dump.explained(
                entry.name.as_deref(),
                d.files.len(),
                is_program(&d.files),
                entry.error.as_deref(),
            );
            return Ok(About {
                sources: sources(d.details.as_ref(), redump.as_deref(), &d.links),
                details: d.details,
                path: d.path,
                volume_id: d.volume_id,
                count_note: count_note(d.redump_tracks, d.files.len()),
                files: d.files,
                explained,
                redump: words::REDUMP,
                sbi: d.sbi,
                overrides_error: d.overrides_error,
                versions: Vec::new(),
            });
        }
        let hashes = lock(&self.checks).hashes.clone();
        let discs: Vec<&Game> = entry.discs.iter().filter_map(|d| known.library.game(d)).collect();
        let mut files = Vec::new();
        let mut listed = Some(0);
        for g in &discs {
            let name = known.name_of(&g.id);
            let dats = known.dats.get(g.console);
            files.extend(verify::file_checks(dats, g, name, |f| hashes.of(f)));
            let tracks = name.and_then(|n| dats.game(n)).map(|r| r.bins().count());
            listed = listed.zip(tracks).map(|(a, b)| a + b);
        }
        let first = discs.first();
        let overrides = first.and_then(|g| g.overrides.as_ref());
        let no_links = BTreeMap::new();
        Ok(About {
            sources: sources(
                entry.details.as_ref(),
                redump.as_deref(),
                overrides.map_or(&no_links, |o| &o.links),
            ),
            path: first
                .map(|g| {
                    g.files
                        .first()
                        .map_or_else(|| g.rel.clone(), |f| f.path.display().to_string())
                })
                .unwrap_or_default(),
            volume_id: first.and_then(|g| g.volume_id.clone()),
            explained: if entry.cartridge {
                cartridge_explained(&entry)
            } else {
                entry.dump.explained(
                    // (All its discs, or the one.)
                    entry.name.as_deref().map(|n| match n.find(" (Disc ") {
                        Some(at) if discs.len() > 1 => &n[..at],
                        _ => n,
                    }),
                    files.len(),
                    is_program(&files),
                    entry.error.as_deref(),
                )
            },
            redump: if entry.cartridge { NO_INTRO } else { words::REDUMP },
            count_note: count_note(listed, files.len()).filter(|_| !entry.cartridge),
            files,
            sbi: first.is_some_and(|g| known.has_sbi(g)),
            overrides_error: first.and_then(|g| g.overrides_error.clone()),
            versions: entry.versions,
            details: entry.details,
        })
    }

    /// Looks for a game's title screen and a picture of it running:
    /// `Event::Shot` tells.
    pub fn shots(self: &Arc<Self>, id: &str) {
        let known = self.known();
        for (kind, name) in [(ImageKind::Title, "title"), (ImageKind::Snap, "snap")] {
            let (app, id, known) = (self.clone(), id.to_owned(), known.clone());
            self.runtime.spawn(async move {
                let found = match server::id_of(&id) {
                    Some(remote) => app.remote_image(remote, name).await,
                    None => {
                        let (Some(g), Some(redump)) = (known.library.game(&id), known.name_of(&id)) else {
                            return;
                        };
                        let pinned = g.overrides.as_ref().and_then(|o| o.thumbnails_name());
                        artwork::image(&app.catalog(), &known.dats, g.console, redump, pinned.as_deref(), kind).await
                    }
                };
                if let Some(path) = found {
                    app.tell(Event::Shot { id, kind: name, path });
                }
            });
        }
    }

    // --- Descriptions -------------------------------------------------------------

    /// The descriptions kept from before, for a library just looked through.
    pub(crate) async fn read_details(&self, known: &Known) {
        let catalog = self.catalog();
        let mut found = HashMap::new();
        for e in known.entries().iter().filter(|e| e.here && e.details.is_none()) {
            if let Some((title, _, overrides)) = known.sought(&e.id)
                && let Some(d) = details::cached(&catalog, e.console, title, overrides).await
            {
                found.insert(e.id.clone(), d);
            }
        }
        *lock(&self.details) = found;
    }

    /// Looks for a game's description, where it may be found. False: refused.
    async fn describe(&self, known: &Known, id: &str) -> bool {
        let catalog = self.catalog();
        let (Some(e), Some((title, tags, overrides))) = (known.find(id), known.sought(id)) else {
            return true;
        };
        if let Some(d) = details::details(&catalog, None, e.console, title, tags, overrides).await {
            lock(&self.details).insert(id.to_owned(), d);
            self.tell(Event::Game { id: id.to_owned() });
        }
        !details::failed_recently(title)
    }

    /// The same for one game now: its page is open.
    pub fn look_up(self: &Arc<Self>, id: &str) {
        let known = self.known();
        let told = lock(&self.details).contains_key(id);
        if !told && known.find(id).is_some_and(|e| e.here && e.undescribed()) {
            let (app, id) = (self.clone(), id.to_owned());
            self.runtime.spawn(async move { app.describe(&known, &id).await });
        }
    }

    /// Looks for the descriptions missing, gently; one search at a time.
    pub(crate) fn fetch_details(self: &Arc<Self>) {
        let app = self.clone();
        let task = self.runtime.spawn(async move {
            loop {
                let known = app.known();
                let mut refused = false;
                // (Thousands of cartridges: only when their page is open.)
                let wanted = |e: &&Entry| e.here && !e.cartridge && e.details.is_none();
                for e in known.entries().iter().filter(wanted) {
                    let Some((title, _, overrides)) = known.sought(&e.id) else {
                        continue;
                    };
                    if !details::wanted(&app.catalog(), e.console, title, overrides) {
                        refused |= details::failed_recently(title);
                        continue;
                    }
                    // Each is several requests, and Wikimedia refuses bursts.
                    let answered = app.describe(&known, &e.id).await;
                    refused |= !answered;
                    let wait = if answered {
                        Duration::from_secs(3)
                    } else {
                        details::REFUSED
                    };
                    tokio::time::sleep(wait).await;
                }
                if !refused {
                    return;
                }
                tokio::time::sleep(details::RETRY_AFTER).await;
            }
        });
        if let Some(old) = lock(&self.searching).replace(task) {
            old.abort();
        }
    }

    // --- Checks ---------------------------------------------------------------------

    /// Checks these games' images against Redump, those here; none given:
    /// every game not checked yet. `Event::Checking` tells how it goes.
    pub fn check_dumps(self: &Arc<Self>, ids: &[String]) {
        let known = self.known();
        let hashes = lock(&self.checks).hashes.clone();
        let unchecked = |discs: &[String]| {
            let mut files = discs
                .iter()
                .filter_map(|d| known.library.game(d))
                .flat_map(|g| &g.files);
            files.any(|f| hashes.of(f).is_none())
        };
        let wanted: Vec<_> = known
            .entries()
            .iter()
            .filter(|e| e.here && e.error.is_none() && (ids.is_empty() || ids.contains(&e.id)))
            // (A cartridge's checksum is known without.)
            .filter(|e| !e.cartridge && unchecked(&e.discs))
            .map(|e| (e.id.clone(), e.discs.clone()))
            .collect();
        let start = {
            let mut c = lock(&self.checks);
            for w in wanted {
                if !c.queue.contains(&w) {
                    c.queue.push_back(w);
                }
            }
            let start = !c.queue.is_empty() && c.running.is_none();
            if start {
                c.runs += 1;
                c.running = Some(c.runs);
            }
            start.then_some(c.runs)
        };
        if let Some(run) = start {
            let app = Arc::downgrade(self);
            self.runtime.spawn_blocking(move || {
                loop {
                    // (The application may be gone meanwhile.)
                    let Some(app) = app.upgrade() else { return };
                    let next = {
                        let mut c = lock(&app.checks);
                        if c.running != Some(run) {
                            return;
                        }
                        let next = c.queue.pop_front();
                        if next.is_none() {
                            c.running = None;
                        }
                        next
                    };
                    let Some((id, discs)) = next else {
                        app.tell(Event::Checking { now: None });
                        return;
                    };
                    app.check(run, &id, &discs);
                }
            });
        }
    }

    /// No more checks: what is read of the one under way is lost.
    pub fn stop_checks(&self) {
        {
            let mut c = lock(&self.checks);
            c.queue.clear();
            c.running = None;
        }
        self.tell(Event::Checking { now: None });
    }

    fn check(self: &Arc<Self>, run: u64, id: &str, discs: &[String]) {
        let known = self.known();
        let hashes = lock(&self.checks).hashes.clone();
        let files: Vec<&GameFile> = discs
            .iter()
            .filter_map(|d| known.library.game(d))
            .flat_map(|g| &g.files)
            .filter(|f| hashes.of(f).is_none())
            .collect();
        let total = files.iter().map(|f| f.size).sum();
        let (mut done, mut told) = (0, None::<Instant>);
        for f in files {
            let sha1 = verify::sha1(f, |n| {
                done += n;
                let c = lock(&self.checks);
                let (going, left) = (c.running == Some(run), c.queue.len());
                drop(c);
                if going && told.is_none_or(|t| t.elapsed() > Duration::from_millis(250)) {
                    told = Some(Instant::now());
                    self.tell(Event::Checking {
                        now: Some(Checking {
                            id: id.to_owned(),
                            done,
                            total,
                            left,
                        }),
                    });
                }
                going
            });
            if lock(&self.checks).running != Some(run) {
                return;
            }
            match sha1 {
                Ok(sha1) => {
                    let mut c = lock(&self.checks);
                    let kept = Arc::make_mut(&mut c.hashes);
                    let (size, mtime) = (f.size, f.mtime);
                    kept.0.insert(key(f), Hash { size, mtime, sha1 });
                }
                Err(e) => {
                    self.problem(format!("{} could not be read: {e:#}", f.name));
                    return;
                }
            }
        }
        // Kept after each game: a library takes a while.
        let hashes = lock(&self.checks).hashes.clone();
        let text = serde_json::to_vec(&*hashes).unwrap_or_default();
        if let Err(e) = crate::write(&self.places.cache.join(FILE), &text) {
            tracing::warn!(error = %e, "keeping the checksums failed");
        }
        // The disc may have another name now, known by its content. (Unless
        // the library was looked through meanwhile: that had these.)
        let mut now = lock(&self.library);
        if Arc::ptr_eq(&now, &known) {
            *now = Arc::new(known.again(&hashes));
        }
        drop(now);
        self.tell(Event::Library);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sources_are_pages() {
        let d = Details {
            wikipedia_url: Some("https://en.wikipedia.org/wiki/Rayman".into()),
            igdb_url: Some("javascript:alert(1)".into()),
            ..Details::default()
        };
        let links = BTreeMap::from([("Site".to_owned(), "https://example.com".to_owned())]);
        let names: Vec<_> = sources(Some(&d), Some("SLES 1"), &links)
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert_eq!(names, ["Wikipedia", "Redump", "Site"]);
    }

    #[test]
    fn checksums_go_with_the_file_as_it_was() {
        let mut f = GameFile {
            name: "a.bin".into(),
            path: "/x/a.bin".into(),
            rel: "a.bin".into(),
            size: 3,
            mtime: 5,
            virt: None,
        };
        let mut h = Hashes::default();
        h.0.insert(
            key(&f),
            Hash {
                size: 3,
                mtime: 5,
                sha1: "abc".into(),
            },
        );
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(FILE), serde_json::to_vec(&h).unwrap()).unwrap();
        let h = Hashes::load(dir.path());
        assert_eq!(h.of(&f).as_deref(), Some("abc"));
        f.mtime = 6;
        assert_eq!(h.of(&f), None);
    }
}
