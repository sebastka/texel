//! Playing the server's games while it is out of reach: whole discs
//! downloaded when asked, with all else playing them needs (BIOS, codes,
//! memory cards), and what the server listed last.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use anyhow::{Context, bail, ensure};
use serde::{Deserialize, Serialize};
use texel_library::platform::Platform;

use crate::server::{self, PREFIX, Remote, RemoteFiles, RemoteGame, plain};
use crate::stream::{self, Disc, KEEP, PLAYING, WAITING};
use crate::{App, Event, lock};

/// Asked for at once, and blocks in each request (the server's most); while
/// a game is played from the server, much less.
const REQUESTS: usize = 2;
const TOGETHER: u64 = 16;
const TOGETHER_PLAYING: u64 = 4;
/// Tried again after these many seconds; then only when asked, or once the
/// server's library is listed again.
const AGAIN: [u64; 5] = [2, 5, 10, 20, 40];
/// How often the interface is told.
const TELL_EVERY: Duration = Duration::from_millis(500);
/// What is whole here does not wait longer for the server's word.
const HURRY: Duration = Duration::from_secs(4);

/// What the server says of a disc, and its SBI file: kept with its blocks.
const FACTS: &str = "disc.json";
const SBI: &str = "disc.sbi";
const CODES: &str = "codes.json";

/// A disc being downloaded, or downloaded: in its directory.
#[derive(Clone, Serialize, Deserialize)]
struct Keep {
    /// The game it is of: its id in the library.
    game: String,
    title: String,
    console: Platform,
    /// Its place among the game's discs.
    disc: usize,
    /// Not stopped by the user.
    on: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DownloadStage {
    /// Its turn has not come.
    Waiting,
    Running,
    /// Stopped by the user, or by what went wrong.
    Stopped,
    Whole,
}

/// A game downloaded, or being so: all its discs.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Download {
    /// The game's id in the library.
    pub id: String,
    pub title: String,
    pub console: Platform,
    /// In bytes: here, and in all (0: not known yet).
    pub have: u64,
    pub size: u64,
    pub stage: DownloadStage,
    pub error: Option<String>,
}

/// What is downloaded now and next, by the server's ids of discs.
#[derive(Default)]
pub(crate) struct Queue {
    waiting: VecDeque<String>,
    now: Option<String>,
    /// A worker runs.
    working: bool,
    /// What went wrong last, by game.
    errors: HashMap<String, String>,
}

fn read<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

impl App {
    fn discs_dir(&self) -> PathBuf {
        self.places.cache.join("server/discs")
    }

    /// Where a disc of the server's is kept.
    pub(crate) fn disc_dir(&self, id: &str) -> PathBuf {
        self.discs_dir().join(plain(id))
    }

    /// Whether the server answered when last asked for its library.
    pub(crate) fn server_answers(&self) -> bool {
        self.server().error.is_none()
    }

    /// A disc of the server's is here whole.
    fn whole(&self, id: &str) -> bool {
        let dir = self.disc_dir(id);
        read::<RemoteFiles>(&dir.join(FACTS)).is_some_and(|d| {
            let (have, size) = stream::on_disk(&dir, &d.files);
            size > 0 && have == size
        })
    }

    /// What the server says of a disc (JSON), else what it said when the
    /// disc is whole here.
    pub(crate) async fn disc_facts(&self, id: &str) -> anyhow::Result<Vec<u8>> {
        let kept = self.disc_dir(id).join(FACTS);
        let ours = if self.whole(id) {
            std::fs::read(&kept).ok()
        } else {
            None
        };
        if let Some(ours) = &ours
            && !self.server_answers()
        {
            return Ok(ours.clone());
        }
        let link = self.need_link()?;
        let limit = if ours.is_some() { HURRY } else { Duration::from_secs(60) };
        let path = format!("games/{id}");
        let asked = tokio::time::timeout(limit, link.bytes(&path)).await;
        match (asked.map_err(anyhow::Error::from).flatten(), ours) {
            (Ok(facts), _) => Ok(facts),
            (Err(e), Some(ours)) => {
                tracing::info!(error = format!("{e:#}"), "a disc is played as it was downloaded");
                Ok(ours)
            }
            (Err(e), None) => Err(e),
        }
    }

    /// A disc of the server's, to read, with its SBI file.
    pub(crate) async fn open_disc(&self, id: &str) -> anyhow::Result<(Arc<Disc>, RemoteFiles, Option<Vec<u8>>)> {
        let facts = self.disc_facts(id).await?;
        let d: RemoteFiles = serde_json::from_slice(&facts)?;
        let dir = self.disc_dir(id);
        let sbi = if d.sbi {
            Some(match std::fs::read(dir.join(SBI)) {
                Ok(kept) => kept,
                Err(_) => self.need_link()?.bytes(&format!("games/{id}/sbi")).await?,
            })
        } else {
            None
        };
        let disc = Disc::open(&self.discs, self.need_link()?, &dir, id, &d.files)?;
        crate::write(&dir.join(FACTS), &facts)?;
        if let Some(sbi) = &sbi {
            crate::write(&dir.join(SBI), sbi)?;
        }
        Ok((disc, d, sbi))
    }

    /// Codes of a downloaded disc: kept with it, for when the server does
    /// not answer.
    pub(crate) fn keep_codes(&self, id: &str, codes: &[u8]) {
        let dir = self.disc_dir(id);
        if dir.join(KEEP).exists()
            && let Err(e) = crate::write(&dir.join(CODES), codes)
        {
            tracing::warn!(error = %e, "keeping a game's codes failed");
        }
    }

    pub(crate) fn kept_codes(&self, id: &str) -> Option<Vec<u8>> {
        std::fs::read(self.disc_dir(id).join(CODES)).ok()
    }

    // --- What the server listed -----------------------------------------------

    fn listed_file(&self, what: &str) -> PathBuf {
        self.places.cache.join("server/library").join(format!("{what}.json"))
    }

    pub(crate) fn keep_listed(&self, what: &str, json: &[u8]) {
        if let Err(e) = crate::write(&self.listed_file(what), json) {
            tracing::warn!(error = %e, "keeping what the server listed failed");
        }
    }

    pub(crate) fn listed<T: serde::de::DeserializeOwned>(&self, what: &str) -> Option<T> {
        read(&self.listed_file(what))
    }

    /// Signed out: what it listed is no longer this user's.
    pub(crate) fn forget_listed(&self) {
        let _ = std::fs::remove_dir_all(self.places.cache.join("server/library"));
    }

    /// The part of the server's library that can be played without it.
    pub(crate) fn kept_remote(&self) -> Option<Remote> {
        self.link()?;
        let mut games: Vec<RemoteGame> = self.listed("games")?;
        // (Most have nothing here: asked of each disc once.)
        games.retain(|g| self.disc_dir(&g.id).join(KEEP).exists() && self.whole(&g.id));
        for p in crate::cartridges::played().filter(|p| p.is_cartridge()) {
            let listed: Vec<RemoteGame> = self.listed(&format!("cartridges-{}", p.key())).unwrap_or_default();
            games.extend(listed.into_iter().filter(|g| self.has_rom(&g.id)));
        }
        let ids: Vec<String> = games.iter().map(|g| g.id.clone()).collect();
        for g in &mut games {
            g.discs.retain(|d| ids.contains(&d.id));
        }
        let mut bioses: Vec<server::RemoteBios> = self.listed("bios").unwrap_or_default();
        bioses.retain(|b| self.bios_file(&b.id).is_file());
        let mut chips: Vec<server::RemoteChip> = self.listed("chips").unwrap_or_default();
        chips.retain(|c| c.file.contains(crate::cartridges::CHIP) && self.bios_file(&c.id).is_file());
        Some(Remote {
            games,
            bioses,
            firmware: Vec::new(),
            chips,
            cartridges: true,
            advance_bios: self.bios_file(texel_player::ADVANCE_BIOS).is_file(),
        })
    }

    // --- Downloads --------------------------------------------------------------

    /// The discs downloaded, or to be, in order.
    fn kept_discs(&self) -> Vec<(String, Keep)> {
        let mut kept: Vec<(String, Keep)> = std::fs::read_dir(self.discs_dir())
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| Some((e.file_name().into_string().ok()?, read(&e.path().join(KEEP))?)))
            .collect();
        kept.sort_by_cached_key(|(_, k): &(String, Keep)| (k.title.to_lowercase(), k.game.clone(), k.disc));
        kept
    }

    /// The games downloaded, and those being so.
    pub fn downloads(&self) -> Vec<Download> {
        let mut out: Vec<Download> = Vec::new();
        let kept = self.kept_discs();
        // (Before the queue: a disc is opened with this held.)
        let open: HashMap<String, Arc<Disc>> = {
            let discs = lock(&self.discs);
            let open = discs.iter().filter_map(|(id, d)| Some((id.clone(), d.upgrade()?)));
            open.collect()
        };
        let q = lock(&self.downloads);
        for (id, k) in kept {
            let (have, size) = match open.get(&id) {
                Some(d) => d.progress(),
                None => {
                    let dir = self.disc_dir(&id);
                    read::<RemoteFiles>(&dir.join(FACTS)).map_or((0, 0), |d| stream::on_disk(&dir, &d.files))
                }
            };
            let stage = if size > 0 && have == size {
                DownloadStage::Whole
            } else if q.now.as_ref() == Some(&id) {
                DownloadStage::Running
            } else if q.waiting.contains(&id) {
                DownloadStage::Waiting
            } else {
                DownloadStage::Stopped
            };
            match out.last_mut().filter(|d| d.id == k.game) {
                Some(d) => {
                    d.have += have;
                    d.size += size;
                    // The one that matters most.
                    d.stage = [
                        DownloadStage::Running,
                        DownloadStage::Waiting,
                        DownloadStage::Stopped,
                        DownloadStage::Whole,
                    ]
                    .into_iter()
                    .find(|s| *s == d.stage || *s == stage)
                    .unwrap_or(stage);
                }
                None => out.push(Download {
                    error: q.errors.get(&k.game).cloned(),
                    id: k.game,
                    title: k.title,
                    console: k.console,
                    have,
                    size,
                    stage,
                }),
            }
        }
        out
    }

    /// A game's download, if it has one.
    pub fn download_of(&self, id: &str) -> Option<Download> {
        self.downloads().into_iter().find(|d| d.id == id)
    }

    fn tell_download(&self, id: &str) {
        self.tell(Event::Download {
            id: id.to_owned(),
            now: self.download_of(id),
        });
    }

    /// Downloads a game of the server's, all its discs, to play it while the
    /// server is out of reach; goes on with one that was stopped.
    pub fn download(self: &Arc<Self>, id: &str) -> anyhow::Result<()> {
        self.need_link()?;
        let known = self.known();
        let e = known.find(id).context("the game is no longer in the library")?;
        ensure!(server::id_of(id).is_some(), "the game is on this computer already");
        for (i, disc) in e.discs.iter().filter_map(|d| server::id_of(d)).enumerate() {
            let keep = Keep {
                game: e.id.clone(),
                title: e.title.clone(),
                console: e.console,
                disc: i,
                on: true,
            };
            crate::write(&self.disc_dir(disc).join(KEEP), &serde_json::to_vec(&keep)?)?;
            self.enqueue(disc);
        }
        lock(&self.downloads).errors.remove(id);
        self.tell_download(id);
        self.work();
        Ok(())
    }

    /// Goes on with what was not finished: the server answers.
    pub(crate) fn resume_downloads(self: &Arc<Self>) {
        for (id, _) in self.kept_discs().into_iter().filter(|(_, k)| k.on) {
            if !self.whole(&id) {
                self.enqueue(&id);
            }
        }
        self.work();
    }

    fn enqueue(&self, disc: &str) {
        let mut q = lock(&self.downloads);
        if q.now.as_deref() != Some(disc) && !q.waiting.iter().any(|d| d == disc) {
            q.waiting.push_back(disc.to_owned());
        }
    }

    /// Stops a game's download; what came stays.
    pub fn stop_download(&self, id: &str) -> anyhow::Result<()> {
        for (disc, k) in self.kept_discs().into_iter().filter(|(_, k)| k.game == id) {
            crate::write(
                &self.disc_dir(&disc).join(KEEP),
                &serde_json::to_vec(&Keep { on: false, ..k })?,
            )?;
            let mut q = lock(&self.downloads);
            q.waiting.retain(|d| *d != disc);
            if q.now.as_ref() == Some(&disc) {
                q.now = None;
            }
        }
        self.tell_download(id);
        Ok(())
    }

    /// Removes a downloaded game from this computer. Blocking: a moment.
    pub fn remove_download(&self, id: &str) -> anyhow::Result<()> {
        self.stop_download(id)?;
        for (disc, _) in self.kept_discs().into_iter().filter(|(_, k)| k.game == id) {
            // Its last blocks come, or the game that plays it holds it.
            let until = Instant::now() + Duration::from_secs(5);
            while lock(&self.discs).get(&disc).is_some_and(|d| d.strong_count() > 0) {
                ensure!(Instant::now() < until, "the game is being played");
                std::thread::sleep(Duration::from_millis(50));
            }
            std::fs::remove_dir_all(self.disc_dir(&disc))?;
        }
        lock(&self.downloads).errors.remove(id);
        self.tell_download(id);
        Ok(())
    }

    /// Downloads what waits, one disc after another.
    fn work(self: &Arc<Self>) {
        {
            let mut q = lock(&self.downloads);
            if q.working || q.waiting.is_empty() {
                return;
            }
            q.working = true;
        }
        let app = self.clone();
        self.runtime.spawn(async move {
            loop {
                let id = {
                    let mut q = lock(&app.downloads);
                    q.now = q.waiting.pop_front();
                    let Some(id) = q.now.clone() else {
                        q.working = false;
                        return;
                    };
                    id
                };
                let Some(k) = read::<Keep>(&app.disc_dir(&id).join(KEEP)) else {
                    continue;
                };
                app.tell_download(&k.game);
                let end = app.download_disc(&id, &k).await;
                {
                    let mut q = lock(&app.downloads);
                    q.now = None;
                    if let Err(e) = &end {
                        tracing::warn!(error = format!("{e:#}"), "a download stopped");
                        q.errors.insert(k.game.clone(), format!("{e:#}"));
                    }
                }
                app.tell_download(&k.game);
            }
        });
    }

    fn wanted(&self, id: &str) -> bool {
        lock(&self.downloads).now.as_deref() == Some(id)
    }

    async fn download_disc(self: &Arc<Self>, id: &str, k: &Keep) -> anyhow::Result<()> {
        let mut failures = 0;
        while self.wanted(id) {
            let before = stream_have(self, id);
            match self.download_rest(id, k).await {
                Ok(()) => return Ok(()),
                Err(e) if server::refused(&e) || full(&e) => return Err(e),
                Err(e) => {
                    // It went on: the network's hiccups are not counted
                    // together.
                    if stream_have(self, id) > before {
                        failures = 0;
                    }
                    let Some(wait) = AGAIN.get(failures) else {
                        return Err(e);
                    };
                    failures += 1;
                    tracing::info!(error = format!("{e:#}"), "a download is tried again");
                    tokio::time::sleep(Duration::from_secs(*wait)).await;
                }
            }
        }
        Ok(())
    }

    async fn download_rest(self: &Arc<Self>, id: &str, k: &Keep) -> anyhow::Result<()> {
        let (disc, ..) = self.open_disc(id).await?;
        // The rest first: it is little, and nothing plays without it.
        let (app, game, own) = (self.clone(), k.game.clone(), id.to_owned());
        tokio::task::spawn_blocking(move || app.fetch_needs(&game, &own)).await??;
        let mut running = tokio::task::JoinSet::new();
        let (mut from, mut told) = ((0, 0), Instant::now());
        while self.wanted(id) {
            // The game's own reads go first.
            while WAITING.load(Ordering::Relaxed) > 0 {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            let playing = PLAYING.load(Ordering::Relaxed) > 0;
            let (requests, together) = if playing {
                (1, TOGETHER_PLAYING)
            } else {
                (REQUESTS, TOGETHER)
            };
            if running.len() < requests {
                if let Some((file, block, n)) = disc.claim(&mut from, together) {
                    let disc = disc.clone();
                    running.spawn(async move { disc.fetch(file, block, n).await });
                    continue;
                }
                if running.is_empty() {
                    let (have, size) = disc.progress();
                    if have == size {
                        return Ok(());
                    }
                    // Some were coming for the game: those that did not.
                    from = (0, 0);
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    continue;
                }
            }
            if let Some(done) = running.join_next().await {
                done??;
            }
            if told.elapsed() >= TELL_EVERY {
                told = Instant::now();
                self.tell_download(&k.game);
            }
        }
        // Stopped: those under way are let come.
        while running.join_next().await.is_some() {}
        Ok(())
    }

    /// The BIOS, memory cards, codes and picture a game is played with.
    /// Blocking.
    fn fetch_needs(&self, game: &str, disc: &str) -> anyhow::Result<()> {
        self.remote_codes(disc)?;
        let Some(e) = self.game(game) else {
            bail!("the game is no longer in the library");
        };
        if let Some(b) = self.bios_of(game).filter(|b| !b.here) {
            self.remote_bios(&b.id)?;
        }
        self.runtime.block_on(self.ask_last_cards(&e));
        if let Some(console) = e.console.console() {
            for card in self.cards_of(&e).iter().filter(|c| c.starts_with(PREFIX)) {
                self.card(console, card)?;
            }
        }
        if let Some(id) = server::id_of(game) {
            self.runtime.block_on(self.remote_cover(id));
        }
        Ok(())
    }
}

/// The disk has no room left: trying again is of no use.
fn full(e: &anyhow::Error) -> bool {
    e.chain()
        .filter_map(|c| c.downcast_ref::<std::io::Error>())
        .any(|e| e.kind() == std::io::ErrorKind::StorageFull)
}

fn stream_have(app: &App, id: &str) -> u64 {
    lock(&app.discs).get(id).and_then(std::sync::Weak::upgrade).map_or_else(
        || {
            let dir = app.disc_dir(id);
            read::<RemoteFiles>(&dir.join(FACTS)).map_or(0, |d| stream::on_disk(&dir, &d.files).0)
        },
        |d| d.progress().0,
    )
}
