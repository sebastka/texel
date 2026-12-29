//! Shared server state: the library, the DATs, hashes and HTTP client.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::Context;
use serde::Serialize;
use tokio::sync::{Mutex, RwLock};

use crate::Config;
use crate::dat::{self, AllDats};
use crate::library::{Console, Game, Library};
use crate::metadata::Igdb;
pub use crate::names::{DiscGroup, DiscRef, Identity, Sbi, split_name};
use crate::verify::HashCache;
use texel_library::{Catalog, names};
pub use texel_library::{cache_key, write_atomic};

pub struct AppState {
    pub config: Config,
    pub http: reqwest::Client,
    pub library: RwLock<Arc<Library>>,
    pub dats: RwLock<Arc<AllDats>>,
    /// Cheat and patch codes (see `codes`).
    pub codes: RwLock<Arc<crate::codes::CodeDb>>,
    pub hashes: RwLock<HashCache>,
    /// Saves, settings and hashes.
    pub db: crate::db::Db,
    pub igdb: Option<Igdb>,
    /// Open CHD/PBP containers, for serving their tracks.
    pub images: Arc<std::sync::Mutex<crate::images::Cache>>,
    pub ready: AtomicBool,
    /// Wakes the builder of zipped images' seek indexes (after a scan).
    zip_indexes: tokio::sync::Notify,
    /// Netplay rooms, in memory.
    pub rooms: crate::netplay::Rooms,
    pub visitor_limits: crate::limits::VisitorLimits,
    /// Netplay's direct connections: STUN and TURN servers (see `ice`).
    pub ice: crate::ice::Ice,
    /// The administrators' settings (see `settings`).
    pub settings: RwLock<crate::settings::Settings>,
    /// The UDP port browsers open netplay's datagram sessions at, once the
    /// endpoint listens (see `webtransport`).
    pub datagram_port: std::sync::OnceLock<u16>,
    /// How games and rooms run, when recorded (see `diagnostics`).
    pub diagnostics: crate::diagnostics::Diagnostics,
    /// Sign-in and sessions.
    pub auth: crate::auth::Auth,
    scan_lock: Mutex<()>,
}

impl AppState {
    pub fn new(
        config: Config,
        db: crate::db::Db,
        hashes: HashCache,
        settings: crate::settings::Settings,
    ) -> anyhow::Result<Self> {
        let http = reqwest::Client::builder()
            .user_agent(concat!("texel/", env!("CARGO_PKG_VERSION")))
            .timeout(Duration::from_secs(300))
            .connect_timeout(Duration::from_secs(20))
            .build()
            .context("building the HTTP client")?;
        // The sign-in provider answers quickly, or the sign-in fails.
        let auth_http = reqwest::Client::builder()
            .user_agent(concat!("texel/", env!("CARGO_PKG_VERSION")))
            .timeout(Duration::from_secs(15))
            .build()
            .context("building the HTTP client")?;
        let auth = crate::auth::Auth::new(
            crate::auth::AuthConfig {
                public_url: config.public_url.clone(),
                oidc: config.oidc(),
                session_days: config.session_days,
                invite_days: config.invite_days,
            },
            auth_http,
        );
        let igdb = match (&config.igdb_client_id, &config.igdb_client_secret) {
            (Some(id), Some(secret)) if config.fetch_metadata => Some(Igdb::new(id.clone(), secret.clone())),
            _ => None,
        };
        let visitor_limits = crate::limits::VisitorLimits::new(&config);
        let ice = crate::ice::Ice::new(
            config.stun_urls.clone(),
            config.turn_urls.clone(),
            config.turn_secret.clone(),
            std::time::Duration::from_secs(config.turn_hours.saturating_mul(3600)),
        );
        Ok(Self {
            hashes: RwLock::new(hashes),
            db,
            config,
            http,
            library: RwLock::new(Arc::new(Library::default())),
            dats: RwLock::new(Arc::new(AllDats::default())),
            codes: RwLock::new(Arc::default()),
            igdb,
            images: Arc::default(),
            ready: AtomicBool::new(false),
            zip_indexes: tokio::sync::Notify::new(),
            rooms: crate::netplay::Rooms::default(),
            visitor_limits,
            ice,
            diagnostics: crate::diagnostics::Diagnostics::new(settings.diagnostics),
            settings: RwLock::new(settings),
            datagram_port: std::sync::OnceLock::new(),
            auth,
            scan_lock: Mutex::new(()),
        })
    }

    /// Where the open-source BIOSes are downloaded (`openbios`).
    pub fn open_bios_dir(&self) -> PathBuf {
        self.config.state.join("cache").join("openbios")
    }

    pub async fn rescan(&self) {
        let _guard = self.scan_lock.lock().await;
        let mut roots = self.config.library_roots();
        // The open-source BIOSes the server downloads (see `openbios`).
        for root in &mut roots {
            let sub = match root.console {
                Console::Ps1 => "ps1",
                Console::Ps2 => "ps2",
            };
            let dir = self.open_bios_dir().join(sub);
            // There before the first download: no "no BIOS directory".
            let _ = std::fs::create_dir_all(&dir);
            root.bios.push(dir);
        }
        let started = std::time::Instant::now();
        let index_dir = self.config.state.join("cache").join("zip-index");
        // Redump's CUE sheets, for BIN files without one.
        let dats = self.dats.read().await.clone();
        match tokio::task::spawn_blocking(move || crate::library::scan(&roots, &index_dir, &dats)).await {
            Ok(lib) => {
                let count = |c| {
                    (
                        lib.bios.iter().filter(|b| b.console == c).count(),
                        lib.games.iter().filter(|g| g.console == c).count(),
                    )
                };
                let (ps1, ps2) = (count(Console::Ps1), count(Console::Ps2));
                tracing::info!(
                    bios = ps1.0,
                    games = ps1.1,
                    ps2_bios = ps2.0,
                    ps2_games = ps2.1,
                    ms = started.elapsed().as_millis() as u64,
                    "library scanned"
                );
                *self.library.write().await = Arc::new(lib);
                self.ready.store(true, Ordering::Relaxed);
                self.zip_indexes.notify_one();
            }
            Err(e) => tracing::error!(error = %e, "library scan failed"),
        }
    }

    /// Builds the DAT indexes from the cached files.
    pub async fn load_cached_dats(&self) {
        *self.dats.write().await = Arc::new(dat::load(&self.catalog().dat_dir()).await);
    }

    /// What the lookups on the internet need.
    pub fn catalog(&self) -> Catalog {
        Catalog {
            http: self.http.clone(),
            cache: self.config.state.join("cache"),
            online: self.config.fetch_metadata,
        }
    }

    /// Brings the DATs up to date (`dat::refresh`) and loads them again.
    pub async fn refresh_dats(&self, force: bool) -> bool {
        let changed = dat::refresh(&self.http, &self.catalog().dat_dir(), force).await;
        if changed {
            self.load_cached_dats().await;
        }
        changed
    }

    /// Brings the codes up to date (`codes::refresh`) and loads them again.
    pub async fn refresh_codes(&self) {
        let catalog = self.catalog();
        if crate::codes::refresh(&catalog).await
            && let Ok(db) = tokio::task::spawn_blocking(move || crate::codes::CodeDb::load(&catalog)).await
        {
            *self.codes.write().await = Arc::new(db);
        }
    }

    /// The SBI file of a protected disc (`names::sbi`).
    pub async fn sbi(&self, game: &Game) -> Option<Sbi> {
        let identity = self.identify(game).await;
        names::sbi(self.dats.read().await.get(game.console), game, || identity)
    }

    /// As `sbi`, for a disc of which only the serial is known.
    pub async fn serial_sbi(&self, serial: &str) -> Option<Arc<Vec<u8>>> {
        names::serial_sbi(self.dats.read().await.get(Console::Ps1), serial)
    }

    pub async fn identify(&self, game: &Game) -> Identity {
        let all = self.dats.read().await.clone();
        let hashes = self.hashes.read().await;
        names::identify(all.get(game.console), game, |f| {
            hashes.get(&f.rel, f.size, f.mtime).map(str::to_owned)
        })
    }

    /// Multi-disc games: game id → its group.
    pub async fn disc_groups(&self) -> HashMap<String, DiscGroup> {
        let lib = self.library.read().await.clone();
        let all = self.dats.read().await.clone();
        let hashes = self.hashes.read().await;
        names::disc_groups(&all, &lib, |g| {
            let hash = |f: &crate::library::GameFile| hashes.get(&f.rel, f.size, f.mtime).map(str::to_owned);
            names::identify(all.get(g.console), g, hash).name
        })
    }

    /// Each image file of a game, checked against the matching Redump
    /// track (by position: CUE sheets list tracks in Redump's order).
    pub async fn file_checks(&self, game: &Game, redump_name: Option<&str>) -> Vec<FileCheck> {
        let all = self.dats.read().await.clone();
        let dats = all.get(game.console);
        let hashes = self.hashes.read().await;
        let bins: Vec<_> = redump_name
            .and_then(|n| dats.game(n))
            .map(|g| g.bins().collect())
            .unwrap_or_default();
        game.files
            .iter()
            .enumerate()
            .map(|(i, f)| {
                let sha1 = hashes.get(&f.rel, f.size, f.mtime).map(str::to_owned);
                let expected = bins.get(i);
                FileCheck {
                    name: f.name.clone(),
                    size: f.size,
                    version: f.version(),
                    matches: match (&sha1, expected) {
                        (Some(h), Some(e)) => Some(*h == e.sha1 && f.size == e.size),
                        (None, Some(e)) if f.size != e.size => Some(false),
                        (Some(_), None) if !dats.games.is_empty() => Some(false),
                        _ => None,
                    },
                    sha1,
                    redump_name: expected.map(|e| e.name.clone()),
                    redump_sha1: expected.map(|e| e.sha1.clone()),
                }
            })
            .collect()
    }

    /// The description of a known-good BIOS dump and who vouches for it,
    /// and whether the Redump BIOS DAT is loaded at all.
    pub async fn bios_model(&self, console: Console, sha1: &str) -> (Option<(String, &'static str)>, bool) {
        names::bios_model(self.dats.read().await.get(console), sha1)
    }
}

/// An image file checked against Redump.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileCheck {
    pub name: String,
    pub size: u64,
    /// Changes with the file (see `GameFile::version`).
    pub version: String,
    /// `None` until hashed.
    pub sha1: Option<String>,
    /// The Redump track at the same position.
    pub redump_name: Option<String>,
    pub redump_sha1: Option<String>,
    /// `None` when unknown (not hashed yet, or no Redump entry).
    pub matches: Option<bool>,
}

/// Builds the seek indexes of the zipped images the last scan found without
/// one, one at a time, after each scan (`AppState::rescan` wakes it). A
/// player reading an image before its turn builds it then (`zipimage`).
pub async fn index_zips(state: Arc<AppState>) {
    // The indexes that could not be built (a damaged or unfinished zip):
    // not tried again until the zip changes, which renames its index.
    let mut failed: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    loop {
        state.zip_indexes.notified().await;
        let lib = state.library.read().await.clone();
        let mut todo: Vec<(PathBuf, crate::zipimage::ZipEntry)> = lib
            .games
            .iter()
            .flat_map(|g| &g.files)
            .filter_map(|f| match &f.virt {
                Some(crate::images::Virtual::Zip(e)) if e.index.as_ref().is_some_and(|i| !i.is_file()) => {
                    Some((f.path.clone(), e.clone()))
                }
                _ => None,
            })
            .collect();
        todo.sort_by(|a, b| a.0.cmp(&b.0));
        todo.dedup_by(|a, b| a.1.index == b.1.index);
        todo.retain(|(_, e)| e.index.as_ref().is_none_or(|i| !failed.contains(i)));
        if todo.is_empty() {
            continue;
        }
        tracing::info!(images = todo.len(), "building zipped images' seek indexes");
        for (zip, entry) in todo {
            let index = entry.index.clone();
            match tokio::task::spawn_blocking(move || crate::zipimage::ensure_index(&zip, &entry).map_err(|e| (zip, e)))
                .await
            {
                Ok(Ok(_)) => {}
                Ok(Err((zip, e))) => {
                    tracing::warn!(zip = %zip.display(), error = format!("{e:#}"), "indexing a zipped image failed");
                    failed.extend(index);
                }
                Err(e) => tracing::warn!(error = %e, "indexing task failed"),
            }
        }
        tracing::info!("zipped images' seek indexes built");
    }
}
