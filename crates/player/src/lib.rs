//! Plays PlayStation and PlayStation 2 games natively: the same emulators
//! as the web app's, their compiled code run by `texel_native_jit`, their
//! pictures drawn by the graphics card (`video`), sound and controllers
//! through SDL (`sound`, `pads`). It has no interface of its own: an
//! application gives it a window to show pictures in (`Player::show`), and
//! learns what happens from `Event`s.
//!
//! The program using it must have `Heap` as its global allocator (see
//! `texel_native_jit::window`).

mod console;
pub mod disc;
mod mouse;
pub mod netplay;
pub mod pads;
mod sound;
mod video;

use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

pub use texel_library::scan::Console;
pub use texel_native_jit::window::Heap;
pub use texel_ps1::cheats::Activation;
pub use video::Window;

/// A disc to put in the drive.
pub type Disc = texel_disc::Disc<Box<dyn texel_disc::FileReader + Send>>;

/// A game to play.
pub struct Game {
    pub console: Console,
    pub bios: Vec<u8>,
    /// None: the BIOS's own menu.
    pub disc: Option<Disc>,
    /// The memory cards' images (None: no card; empty: a new one).
    pub cards: [Option<Vec<u8>>; 2],
    /// A state to start from (`Player::save_state`'s).
    pub state: Option<Vec<u8>>,
    /// SingStar's microphones are plugged in (PlayStation 2).
    pub microphones: bool,
    pub settings: Settings,
}

/// What can change while a game runs (`Player::set`).
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// 0 to 1.
    pub volume: f32,
    /// Pictures scaled smoothly, or with sharp pixels.
    pub smooth: bool,
    /// The shape of the picture (None: it fills the window).
    pub ratio: Option<f32>,
    /// The PlayStation's resolution, 1 to 4 times its own.
    pub scale: u8,
    /// The PlayStation's polygons without its rounding.
    pub precise: bool,
    /// The PlayStation's 3D games drawn for a 16:9 picture.
    pub widescreen: bool,
    pub codes: Codes,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            volume: 1.0,
            smooth: true,
            ratio: Some(4.0 / 3.0),
            scale: 1,
            precise: false,
            widescreen: false,
            codes: Codes::default(),
        }
    }
}

/// Cheat and patch codes (the PlayStation's).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Codes {
    /// Name, code, when it runs.
    pub codes: Vec<(String, String, Activation)>,
    /// The processor's speed the codes ask for, in percent.
    pub overclock: Option<u32>,
    /// The memory they ask for.
    pub ram_mib: Option<u32>,
}

/// What a player tells its application, from its own threads.
#[derive(Debug)]
pub enum Event {
    /// The game runs; what draws it (the graphics card's name).
    Started { renderer: String },
    /// Each second: the frames run in it, and the picture's own size.
    Speed { fps: f32, full: f32, size: (u32, u32) },
    /// The game wrote to a memory card: its image.
    Card { slot: usize, image: Vec<u8> },
    /// Codes that cannot run, and why.
    CodesRefused(Vec<(String, String)>),
    /// How the room's game goes, when that changes.
    Room(netplay::Status),
    /// The game stopped: nothing runs any more.
    Failed(String),
}

/// A state saved: compressed (gzip, as the web app's), with its picture
/// (PNG).
pub struct Saved {
    pub state: Vec<u8>,
    pub picture: Option<Vec<u8>>,
}

type Reply<T> = Box<dyn FnOnce(Result<T, String>) + Send>;

/// What the console's thread is asked.
enum Do {
    Pause(bool),
    Fast(bool),
    Set(Settings),
    Save(Reply<Saved>),
    Load(Vec<u8>, Reply<()>),
    Picture(Reply<Vec<u8>>),
    Reset,
    Disc(Disc, Reply<()>),
    Analog(usize),
    Room(netplay::Room, Arc<dyn Fn(netplay::Out) + Send + Sync>),
    Net(netplay::In),
    Stop,
}

/// A game being played. Dropped: it stops, its memory cards saved first.
pub struct Player {
    to: Sender<Do>,
    video: video::Handle,
    keys: Arc<Mutex<[pads::Pad; 2]>>,
    mouse: Arc<Mutex<mouse::Mouse>>,
    console: Option<std::thread::JoinHandle<()>>,
}

impl Player {
    /// Starts a game: `events` hears of it, called from the player's
    /// threads.
    pub fn start(game: Game, events: impl Fn(Event) + Send + Sync + 'static) -> Self {
        let events: Arc<dyn Fn(Event) + Send + Sync> = Arc::new(events);
        let (to, from) = channel();
        let video = video::Handle::spawn(game.console);
        let keys = Arc::<Mutex<[pads::Pad; 2]>>::default();
        let mouse = Arc::<Mutex<mouse::Mouse>>::default();
        let (draw, inputs, moves) = (video.clone(), keys.clone(), mouse.clone());
        let console = std::thread::Builder::new()
            .name("console".into())
            .spawn(move || {
                if let Err(e) = console::run(game, &from, &draw, &inputs, &moves, &*events) {
                    tracing::error!(error = e, "the game stopped");
                    events(Event::Failed(e));
                }
            })
            .ok();
        Self {
            to,
            video,
            keys,
            mouse,
            console,
        }
    }

    fn send(&self, d: Do) {
        // (A game that failed hears nothing: its application knows.)
        let _ = self.to.send(d);
    }

    /// Shows pictures in `window`, `size` pixels large.
    pub fn show(&self, window: Window, size: (u32, u32)) {
        self.video.show(Some(window), size);
    }

    /// Shows pictures nowhere: once this returns, the window can go.
    pub fn hide(&self) {
        self.video.show(None, (0, 0));
    }

    pub fn resize(&self, size: (u32, u32)) {
        self.video.resize(size);
    }

    /// What is held on the keyboard, for controller `port`: added to its
    /// controller's.
    pub fn keys(&self, port: usize, pad: pads::Pad) {
        if let Some(p) = lock(&self.keys).get_mut(port) {
            *p = pad;
        }
    }

    /// The mouse moved, in pixels: the first controller's right stick.
    pub fn mouse_moved(&self, dx: f32, dy: f32) {
        lock(&self.mouse).moved(dx, dy);
    }

    /// The mouse plays no more: the stick comes to rest.
    pub fn mouse_rests(&self) {
        lock(&self.mouse).rest();
    }

    pub fn pause(&self, on: bool) {
        self.send(Do::Pause(on));
    }

    /// As fast as it can, without sound.
    pub fn fast(&self, on: bool) {
        self.send(Do::Fast(on));
    }

    pub fn set(&self, settings: Settings) {
        self.send(Do::Set(settings));
    }

    pub fn save_state(&self, done: impl FnOnce(Result<Saved, String>) + Send + 'static) {
        self.send(Do::Save(Box::new(done)));
    }

    pub fn load_state(&self, state: Vec<u8>, done: impl FnOnce(Result<(), String>) + Send + 'static) {
        self.send(Do::Load(state, Box::new(done)));
    }

    /// The picture now, as PNG.
    pub fn picture(&self, done: impl FnOnce(Result<Vec<u8>, String>) + Send + 'static) {
        self.send(Do::Picture(Box::new(done)));
    }

    pub fn reset(&self) {
        self.send(Do::Reset);
    }

    /// Another disc in the drive, the game running (a game's second disc).
    pub fn change_disc(&self, disc: Disc, done: impl FnOnce(Result<(), String>) + Send + 'static) {
        self.send(Do::Disc(disc, Box::new(done)));
    }

    /// For a room's connection.
    pub fn line(&self) -> Line {
        Line(self.to.clone())
    }

    /// The controller's Analog button.
    pub fn press_analog(&self, port: usize) {
        self.send(Do::Analog(port));
    }
}

/// A player's end of a room's connection. It outlives the player: nothing
/// hears it then.
#[derive(Clone)]
pub struct Line(Sender<Do>);

impl Line {
    /// The game is a room's from now on, run in step with its members: `out`
    /// is told what to send them, from the player's threads. In a room
    /// already, its session starts again.
    pub fn join(&self, room: netplay::Room, out: impl Fn(netplay::Out) + Send + Sync + 'static) {
        let _ = self.0.send(Do::Room(room, Arc::new(out)));
    }

    /// What came from the room.
    pub fn send(&self, msg: netplay::In) {
        let _ = self.0.send(Do::Net(msg));
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.send(Do::Stop);
        if let Some(t) = self.console.take() {
            let _ = t.join();
        }
        self.video.stop();
    }
}

fn lock<T: ?Sized>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}
