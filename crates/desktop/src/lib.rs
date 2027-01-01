//! The desktop application without its interface, which each desktop has
//! its own of: the library and what is known of its games (`library`),
//! memory cards and save states (`saves`), settings (`settings`), and
//! starting a game with all of it (`play`).
//!
//! `App`'s methods answer at once, but for those that say they block; what
//! takes time ends with an `Event`, from other threads.

mod about;
mod cartridges;
mod diagnostics;
mod library;
mod offline;
mod peers;
mod play;
mod reads;
mod room;
mod saves;
mod server;
mod settings;
mod stream;

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::Serialize;
use texel_library::Catalog;
pub use texel_library::platform::Platform;
pub use texel_library::scan::Console;
pub use texel_player as player;

pub use about::{About, Checking, Source};
pub use cartridges::{CartridgeSave, Listed, Saved, Typed, consoles};
pub use library::{BiosEntry, Code, CodeList, Entry, FirmwareEntry, shown_title};
pub use offline::{Download, DownloadStage};
pub use peers::{PeerState, PeerStatus};
pub use play::{Options, Playing};
pub use room::RoomStatus;
pub use saves::{Card, StateSlot};
pub use server::ServerStatus;
pub use settings::{GameSettings, Settings};

/// Save states a game has.
pub const SLOTS: u8 = 4;

/// What the interface is told.
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "event", rename_all = "camelCase")]
pub enum Event {
    /// The library was looked through: its lists are new.
    Library,
    /// It is being looked through (or no longer); while discs are read for
    /// the first time: how many were, of how many.
    Scanning { on: bool, read: usize, all: usize },
    /// A game's cover was found.
    Cover { id: String, path: PathBuf },
    /// More is known of a game (`App::game`).
    Game { id: String },
    /// A game's title screen ("title"), or a picture of it ("snap"), was
    /// found.
    Shot {
        id: String,
        kind: &'static str,
        path: PathBuf,
    },
    /// How far the dumps' checks are (none: no longer).
    Checking { now: Option<Checking> },
    /// The server: signed in, out, or no longer answering.
    Server,
    /// A game's zipped disc was read, and can be played.
    Prepared { id: String, error: Option<String> },
    /// How a game's download goes (none: removed).
    Download { id: String, now: Option<Download> },
    /// How games run is told to the server, or no longer.
    Recorded { on: bool },
    /// Something of the room changed (`App::room_status`).
    Room,
    /// The room's host started a game, which this member is to follow
    /// (`App::play_room`), or stopped it (no title).
    RoomGame { title: Option<String> },
    /// Out of the room, and why (empty: this member left).
    RoomEnded { why: String },
    /// Something went wrong that the player should know of.
    Problem { text: String },
}

/// Where the application keeps things.
#[derive(Clone, Debug)]
pub struct Places {
    /// Settings.
    pub config: PathBuf,
    /// Memory cards and save states: worth a backup.
    pub data: PathBuf,
    /// What can be found again: names, covers, codes.
    pub cache: PathBuf,
}

impl Places {
    /// This user's.
    pub fn usual() -> anyhow::Result<Self> {
        use etcetera::base_strategy::{BaseStrategy, choose_native_strategy};
        let user = choose_native_strategy()?;
        Ok(Self {
            config: user.config_dir().join("texel"),
            data: user.data_dir().join("texel"),
            cache: user.cache_dir().join("texel"),
        })
    }
}

/// The threads of what waits (downloads, scans), let go of at the end: the
/// last to hold the application may be one of them.
struct Background(Option<tokio::runtime::Runtime>);

impl std::ops::Deref for Background {
    type Target = tokio::runtime::Runtime;

    fn deref(&self) -> &Self::Target {
        self.0.as_ref().expect("there until dropped")
    }
}

impl Drop for Background {
    fn drop(&mut self) {
        if let Some(r) = self.0.take() {
            r.shutdown_background();
        }
    }
}

pub struct App {
    places: Places,
    settings: Mutex<Settings>,
    library: Mutex<Arc<library::Known>>,
    /// Versions of the server's games opened, by id (`App::version`).
    others: Mutex<std::collections::HashMap<String, Entry>>,
    catalog: Mutex<Catalog>,
    covers: Mutex<library::Covers>,
    /// The descriptions found, by game; the search for others.
    details: Mutex<std::collections::HashMap<String, texel_library::details::Details>>,
    searching: Mutex<Option<tokio::task::JoinHandle<()>>>,
    checks: Mutex<about::Checks>,
    server: Mutex<server::ServerState>,
    room: Mutex<Option<Arc<room::Room>>>,
    running: Mutex<Option<play::Running>>,
    /// Memory cards go to the server one at a time.
    sending: tokio::sync::Mutex<()>,
    /// Held while a zipped disc is read for the first time.
    zips: Mutex<()>,
    /// The server's discs open now, and those being downloaded.
    discs: stream::Discs,
    downloads: Mutex<offline::Queue>,
    /// The server's cards whose saves go to another one, made when both
    /// were changed (`server::App::send_cards`).
    moved: Mutex<std::collections::HashMap<String, String>>,
    recording: Mutex<diagnostics::Recording>,
    runtime: Background,
    tell: Box<dyn Fn(Event) + Send + Sync>,
}

impl App {
    /// The application, its library not looked through yet (`rescan`).
    pub fn new(places: Places, tell: impl Fn(Event) + Send + Sync + 'static) -> anyhow::Result<Arc<Self>> {
        // (Already there when made twice, in tests.)
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        for dir in [&places.config, &places.data, &places.cache] {
            std::fs::create_dir_all(dir)?;
        }
        let settings = Settings::load(&places.config);
        let http = reqwest::Client::builder()
            .user_agent(concat!("texel/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(std::time::Duration::from_secs(10))
            .read_timeout(std::time::Duration::from_secs(30))
            .build()?;
        let catalog = Catalog {
            http,
            cache: places.cache.clone(),
            online: settings.online,
        };
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("background")
            .build()?;
        let checks = about::Checks::kept(&places.cache);
        let app = Arc::new(Self {
            places,
            settings: Mutex::new(settings),
            library: Mutex::default(),
            others: Mutex::default(),
            catalog: Mutex::new(catalog),
            covers: Mutex::default(),
            details: Mutex::default(),
            searching: Mutex::default(),
            checks: Mutex::new(checks),
            server: Mutex::default(),
            room: Mutex::default(),
            running: Mutex::default(),
            sending: tokio::sync::Mutex::default(),
            zips: Mutex::default(),
            discs: Mutex::default(),
            downloads: Mutex::default(),
            moved: Mutex::default(),
            recording: Mutex::default(),
            runtime: Background(Some(runtime)),
            tell: Box::new(tell),
        });
        app.first_cards()?;
        app.sign_in_again();
        Ok(app)
    }

    pub fn settings(&self) -> Settings {
        lock(&self.settings).clone()
    }

    /// Changes settings, and keeps them.
    pub fn change(self: &Arc<Self>, f: impl FnOnce(&mut Settings)) {
        let (old, new) = {
            let mut s = lock(&self.settings);
            let old = s.clone();
            f(&mut s);
            (old, s.clone())
        };
        if old == new {
            return;
        }
        if let Err(e) = new.save(&self.places.config) {
            self.problem(format!("The settings could not be saved: {e}"));
        }
        lock(&self.catalog).online = new.online;
        new.controllers();
        if (&old.games, &old.bioses, old.online) != (&new.games, &new.bioses, new.online) {
            self.rescan();
        }
    }

    fn catalog(&self) -> Catalog {
        lock(&self.catalog).clone()
    }

    fn known(&self) -> Arc<library::Known> {
        lock(&self.library).clone()
    }

    fn tell(&self, e: Event) {
        (self.tell)(e);
    }

    fn problem(&self, text: String) {
        tracing::warn!("{text}");
        self.record_log("warning", "app", &text);
        self.tell(Event::Problem { text });
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Writes a file whole, or not at all. Blocking.
fn write(path: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(".new");
    let new = path.with_file_name(name);
    let mut f = std::fs::File::create(&new)?;
    f.write_all(data)?;
    // On the disk before it takes the old one's place: a save must survive
    // a power cut.
    f.sync_all()?;
    std::fs::rename(&new, path)
}
