//! Plays games natively: the same emulators as the web app's, the
//! PlayStations' compiled code run by `texel_native_jit`, their pictures
//! drawn by the graphics card (`video`), sound and controllers through SDL
//! (`sound`, `pads`). It has no interface of its own: an
//! application gives it a window to show pictures in (`Player::show`), and
//! learns what happens from `Event`s.
//!
//! The program using it must have `Heap` as its global allocator (see
//! `texel_native_jit::window`).

mod aim;
mod clock;
mod console;
pub mod disc;
mod kind;
mod mouse;
mod n64;
pub mod netplay;
pub mod pads;
mod sound;
mod video;

use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

pub use aim::Aim;
pub use kind::{Kind, check_save, program_needed};
pub use texel_cartridge::{Look as Colours, Pointer, Senses};
pub use texel_library::platform::Platform;
pub use texel_library::scan::Console;
pub use texel_native_jit::window::Heap;
pub use texel_ps1::cheats::Activation;
pub use video::Window;

/// A disc to put in the drive.
pub type Disc = texel_disc::Disc<Box<dyn texel_disc::FileReader + Send>>;

/// What plays a console's cartridges, if they can be played.
pub fn cartridges(p: Platform) -> Option<Kind> {
    Kind::of(p)
}

/// The Game Boy Advance's own BIOS, which Texel's stands in for otherwise: 16
/// digits of its SHA-1, as the library names it.
pub const ADVANCE_BIOS: &str = "300c20df6731a339";

/// A cartridge; without a `rom`, none (see `Second`).
#[derive(Default)]
pub struct Cartridge {
    /// Its file's name.
    pub name: String,
    pub rom: Vec<u8>,
    /// What was saved in it.
    pub save: Option<Vec<u8>>,
    /// What its saves are kept under, for `Event::Cartridge`; empty: not
    /// kept, nor told.
    pub key: String,
}

/// Another console, linked to the first.
pub struct Second {
    /// Its own, while the game runs: the room's, in one.
    pub id: u32,
    /// In a room: the member who brought it.
    pub by: u8,
    pub cartridge: Cartridge,
    /// As `Settings::colours`.
    pub colours: Colours,
    /// This player's; else another's of the room, whose save comes from
    /// them.
    pub mine: bool,
}

/// A game to play.
pub struct Game {
    pub console: Platform,
    /// (Empty for a cartridge, but for a Game Boy Advance to start with its
    /// own.)
    pub bios: Vec<u8>,
    /// The program of the cartridge's chip, when it needs one
    /// (`cartridge::Start::boot`).
    pub program: Option<Vec<u8>>,
    /// Of a console with cartridges; the discs and cards below are the
    /// others'.
    pub cartridge: Option<Cartridge>,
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

/// The shape of the picture.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Shape {
    /// As on the console: a television's, or its own screen's.
    #[default]
    Own,
    /// Width over height.
    Ratio(f32),
    /// The window's.
    Fill,
}

/// What can change while a game runs (`Player::set`).
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// 0 to 1.
    pub volume: f32,
    /// Pictures scaled smoothly, or with sharp pixels.
    pub smooth: bool,
    pub shape: Shape,
    /// The PlayStation's resolution, 1 to 4 times its own.
    pub scale: u8,
    /// The PlayStation's polygons without its rounding.
    pub precise: bool,
    /// The PlayStation's 3D games drawn for a 16:9 picture.
    pub widescreen: bool,
    /// An old Game Boy game's: which console it is in is chosen when it
    /// starts, its shades at any time.
    pub colours: Colours,
    pub codes: Codes,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            volume: 1.0,
            smooth: true,
            shape: Shape::Own,
            scale: 1,
            precise: false,
            widescreen: false,
            colours: Colours::default(),
            codes: Codes::default(),
        }
    }
}

/// Cheat and patch codes.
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
    /// The game runs; what draws it (the graphics card's name); what its
    /// cartridge and console have.
    Started { renderer: String, senses: Senses },
    /// The picture's width over its height, as on the console: a
    /// television's (4:3) until told.
    Ratio(f32),
    /// The consoles linked now (`Second::id`), from the second on; or why
    /// one cannot be. `wireless`: by adapters, not a cable.
    Linked {
        ids: Vec<u32>,
        wireless: bool,
        /// One of them, or the first, reads cards.
        cards: bool,
        error: Option<String>,
    },
    /// Each second: the frames run in it, and the picture's own size.
    Speed { fps: f32, full: f32, size: (u32, u32) },
    /// The game wrote to a memory card: its image.
    Card { slot: usize, image: Vec<u8> },
    /// The game wrote to a cartridge: its memory, whole, and what it is kept
    /// under (`Cartridge::key`).
    Cartridge { key: String, save: Vec<u8> },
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
    Light(u8),
    Point(Option<Pointer>),
    Pak(usize, String),
    Wireless(bool),
    Cards(Vec<u8>, Reply<()>),
    Link(Box<Second>),
    Unlink(u32),
    Room(netplay::Room, Arc<dyn Fn(netplay::Out) + Send + Sync>),
    Net(netplay::In),
    Stop,
}

/// A game being played. Dropped: it stops, its memory cards saved first.
pub struct Player {
    to: Sender<Do>,
    video: video::Handle,
    keys: Arc<Mutex<pads::Pad>>,
    mouse: Arc<Mutex<mouse::Mouse>>,
    aim: Arc<Mutex<Option<Aim>>>,
    console: Option<std::thread::JoinHandle<()>>,
}

impl Player {
    /// Starts a game: `events` hears of it, called from the player's
    /// threads.
    pub fn start(game: Game, events: impl Fn(Event) + Send + Sync + 'static) -> Self {
        let events: Arc<dyn Fn(Event) + Send + Sync> = Arc::new(events);
        let (to, from) = channel();
        let video = video::Handle::spawn(game.console);
        let keys = Arc::<Mutex<pads::Pad>>::default();
        let mouse = Arc::<Mutex<mouse::Mouse>>::default();
        let aim = Arc::<Mutex<Option<Aim>>>::default();
        let hands = console::Hands {
            keys: keys.clone(),
            mouse: mouse.clone(),
            aim: aim.clone(),
        };
        let draw = video.clone();
        let console = std::thread::Builder::new()
            .name("console".into())
            .spawn(move || {
                if let Err(e) = console::run(game, &from, &draw, &hands, &*events) {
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
            aim,
            console,
        }
    }

    fn send(&self, d: Do) {
        // (A game that failed hears nothing: its application knows.)
        let _ = self.to.send(d);
    }

    /// Shows pictures in `window`, `size` pixels large.
    pub fn show(&self, window: Window, size: (u32, u32)) {
        lock(&self.mouse).window = size;
        self.video.show(Some(window), size);
    }

    /// Shows pictures nowhere: once this returns, the window can go.
    pub fn hide(&self) {
        self.video.show(None, (0, 0));
    }

    pub fn resize(&self, size: (u32, u32)) {
        lock(&self.mouse).window = size;
        self.video.resize(size);
    }

    /// What is held on the keyboard: its player's (`pads::keyboard`), with
    /// what is held on their controller.
    pub fn keys(&self, pad: pads::Pad) {
        *lock(&self.keys) = pad;
    }

    /// The mouse moved, in pixels: the right stick of the keyboard's player.
    pub fn mouse_moved(&self, dx: f32, dy: f32) {
        lock(&self.mouse).moved(dx, dy);
    }

    /// A button of it (0: the left one, 1: the right): whether the console
    /// has a mouse of its own, which takes it.
    pub fn mouse_button(&self, k: usize, pressed: bool) -> bool {
        lock(&self.mouse).button(k, pressed)
    }

    /// The mouse plays no more: the stick comes to rest.
    pub fn mouse_rests(&self) {
        lock(&self.mouse).rest();
    }

    /// Where a light gun points, for a console that takes one (None: it is
    /// not plugged in). Not in a room: the others would not know.
    pub fn aim(&self, aim: Option<Aim>) {
        *lock(&self.aim) = aim;
    }

    /// What is plugged in a controller's place, for a console that takes it
    /// (None: nothing). Not in a room: each has a controller there.
    pub fn point_with(&self, pointer: Option<Pointer>) {
        lock(&self.mouse).set_plain(pointer == Some(Pointer::Mouse));
        self.aim(None);
        self.send(Do::Point(pointer));
    }

    /// What is plugged in a controller that takes something (a Nintendo 64's):
    /// "memory" (a Controller Pak), "rumble" or "none". Not in a room: what
    /// the host had stays.
    pub fn pak(&self, port: usize, name: &str) {
        self.send(Do::Pak(port, name.to_owned()));
    }

    /// The sun on a cartridge's sensor, from night (0) to noon.
    pub fn light(&self, light: u8) {
        self.send(Do::Light(light));
    }

    /// Cards with dot codes for the e-Reader, from a file or a picture (a
    /// `.pgm`): in a room, its host shows them.
    pub fn cards(&self, file: Vec<u8>, done: impl FnOnce(Result<(), String>) + Send + 'static) {
        self.send(Do::Cards(file, Box::new(done)));
    }

    /// Wireless adapters link the consoles, or the cable: in a room, its
    /// host chooses.
    pub fn wireless(&self, on: bool) {
        self.send(Do::Wireless(on));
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

    /// One more console linked to this one: `Event::Linked` tells. In a
    /// room: one of its members brought it. The host links it once it has
    /// its cartridge and what that saved; the others need the cartridge for
    /// the host's state.
    pub fn link(&self, second: Second) {
        let _ = self.0.send(Do::Link(Box::new(second)));
    }

    /// No more.
    pub fn unlink(&self, id: u32) {
        let _ = self.0.send(Do::Unlink(id));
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
