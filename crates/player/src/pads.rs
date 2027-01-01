//! Controllers, through SDL, read in a thread of their own: which plays on
//! which port, what is held on each, their buttons' places, their rumble.

use std::collections::HashMap;
use std::ffi::CStr;
use std::sync::{Mutex, Once, mpsc};
use std::time::{Duration, Instant};

#[allow(clippy::wildcard_imports)]
use sdl3_sys::everything::*;

use crate::lock;
use crate::netplay::PORTS;

/// Players here, but for consoles linked.
const TWO: usize = 2;

/// What is held on a controller: the buttons as the console's controller
/// has them (1: pressed), its sticks (left x and y, right x and y; 128: at
/// rest).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pad {
    pub buttons: u16,
    pub axes: [u8; 4],
}

impl Default for Pad {
    fn default() -> Self {
        Self {
            buttons: 0,
            axes: [128; 4],
        }
    }
}

impl Pad {
    /// Both at once: any button held on either, the stick pushed further.
    #[must_use]
    pub fn with(self, other: Self) -> Self {
        let mut axes = self.axes;
        for (a, b) in axes.iter_mut().zip(other.axes) {
            if b.abs_diff(128) > a.abs_diff(128) {
                *a = b;
            }
        }
        Self {
            buttons: self.buttons | other.buttons,
            axes,
        }
    }
}

/// The console's buttons, in the order of their bits.
pub const BUTTONS: [&str; 16] = [
    "Select", "L3", "R3", "Start", "Up", "Right", "Down", "Left", "L2", "R2", "L1", "R1", "Triangle", "Circle",
    "Cross", "Square",
];

/// What a button is played with: one of SDL's buttons (its number), or a
/// trigger (`TRIGGER` plus 0 for the left one, 1 for the right).
pub type Control = u8;
pub const TRIGGER: Control = 100;

/// A control for each of `BUTTONS`.
pub type Mapping = [Control; 16];

/// By the buttons' places: the console's controller, as if it were this
/// one.
pub fn usual() -> Mapping {
    [
        SDL_GAMEPAD_BUTTON_BACK,
        SDL_GAMEPAD_BUTTON_LEFT_STICK,
        SDL_GAMEPAD_BUTTON_RIGHT_STICK,
        SDL_GAMEPAD_BUTTON_START,
        SDL_GAMEPAD_BUTTON_DPAD_UP,
        SDL_GAMEPAD_BUTTON_DPAD_RIGHT,
        SDL_GAMEPAD_BUTTON_DPAD_DOWN,
        SDL_GAMEPAD_BUTTON_DPAD_LEFT,
        SDL_GAMEPAD_BUTTON_INVALID,
        SDL_GAMEPAD_BUTTON_INVALID,
        SDL_GAMEPAD_BUTTON_LEFT_SHOULDER,
        SDL_GAMEPAD_BUTTON_RIGHT_SHOULDER,
        SDL_GAMEPAD_BUTTON_NORTH,
        SDL_GAMEPAD_BUTTON_EAST,
        SDL_GAMEPAD_BUTTON_SOUTH,
        SDL_GAMEPAD_BUTTON_WEST,
    ]
    .map(|b| match b.0 {
        // The triggers: L2 first.
        -1 => TRIGGER,
        n => n as Control,
    })
    .iter()
    .enumerate()
    .map(|(i, &c)| if i == 9 { TRIGGER + 1 } else { c })
    .collect::<Vec<_>>()
    .try_into()
    .unwrap_or([0; 16])
}

/// What a controller does in menus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Move {
    Up,
    Down,
    Left,
    Right,
    Accept,
    Back,
    /// The page or tab before, after.
    Previous,
    Next,
    /// Opens the game's menu, or closes it: the Guide button; Select and
    /// Start held a second, for controllers without one, or whose Guide
    /// button is the system's.
    Menu,
}

const MOVES: [Move; 9] = [
    Move::Up,
    Move::Down,
    Move::Left,
    Move::Right,
    Move::Accept,
    Move::Back,
    Move::Previous,
    Move::Next,
    Move::Menu,
];

/// A direction held moves again after this, then so often.
const AGAIN_AFTER: Duration = Duration::from_millis(400);
const AGAIN_EVERY: Duration = Duration::from_millis(110);
const HELD_FOR_MENU: Duration = Duration::from_secs(1);

/// A controller, followed from one read to the next.
#[derive(Default)]
struct Hand {
    /// The moves held, a bit each.
    held: u16,
    again: Option<Instant>,
    /// Select and Start: since when.
    both: Option<Instant>,
    /// Controls held since a menu closed: not the game's until released.
    stale: Held,
}

impl Hand {
    /// The moves made since the last read; in a game, only the menu's.
    fn moves(&mut self, held: &Held, menus: bool, now: Instant) -> Vec<Move> {
        let button = |b: SDL_GamepadButton| held.has(b.0 as Control);
        // Well pushed: menus are not walked through by a stick at rest.
        let [x, y, ..] = held.sticks;
        let far = |v: i16, to: i16| i32::from(v) * i32::from(to) > 18_000;
        let both = button(SDL_GAMEPAD_BUTTON_BACK) && button(SDL_GAMEPAD_BUTTON_START);
        if both {
            self.both.get_or_insert(now);
        } else {
            self.both = None;
        }
        let on = [
            button(SDL_GAMEPAD_BUTTON_DPAD_UP) || far(y, -1),
            button(SDL_GAMEPAD_BUTTON_DPAD_DOWN) || far(y, 1),
            button(SDL_GAMEPAD_BUTTON_DPAD_LEFT) || far(x, -1),
            button(SDL_GAMEPAD_BUTTON_DPAD_RIGHT) || far(x, 1),
            button(SDL_GAMEPAD_BUTTON_SOUTH),
            button(SDL_GAMEPAD_BUTTON_EAST),
            button(SDL_GAMEPAD_BUTTON_LEFT_SHOULDER),
            button(SDL_GAMEPAD_BUTTON_RIGHT_SHOULDER),
            button(SDL_GAMEPAD_BUTTON_GUIDE) || self.both.is_some_and(|t| now - t >= HELD_FOR_MENU),
        ];
        let bits = on.iter().enumerate().fold(0, |m, (i, on)| m | u16::from(*on) << i);
        let mut new = bits & !self.held;
        self.held = bits;
        if !menus {
            self.again = None;
            new &= 1 << 8;
        } else if new & 0xf != 0 {
            self.again = Some(now + AGAIN_AFTER);
        } else if bits & 0xf == 0 {
            self.again = None;
        } else if self.again.is_some_and(|t| now >= t) {
            self.again = Some(now + AGAIN_EVERY);
            new |= bits & 0xf;
        }
        (0..9).filter(|i| new & 1 << i != 0).map(|i| MOVES[i]).collect()
    }
}

/// A controller plugged in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Controller {
    /// This one's, while it is plugged in.
    pub id: u32,
    /// The same for every controller of its kind.
    pub kind: String,
    pub name: String,
    /// The port it plays on.
    pub port: Option<usize>,
}

/// What a controller has held: SDL's buttons as bits, the triggers, the
/// sticks.
#[derive(Clone, Copy, Debug, Default)]
struct Held {
    buttons: u32,
    triggers: [i16; 2],
    sticks: [i16; 4],
}

impl Held {
    fn has(&self, c: Control) -> bool {
        match c {
            0..32 => self.buttons & (1 << c) != 0,
            // As far as a hair trigger: the console's L2 and R2 are buttons.
            TRIGGER.. => self.triggers.get(usize::from(c - TRIGGER)).is_some_and(|&t| t > 8000),
            _ => false,
        }
    }

    /// Without what `other` has, but for its sticks.
    fn without(mut self, other: &Self) -> Self {
        self.buttons &= !other.buttons;
        for (t, o) in self.triggers.iter_mut().zip(other.triggers) {
            if o > 0 {
                *t = 0;
            }
        }
        self
    }

    fn pad(&self, mapping: &Mapping) -> Pad {
        let mut pad = Pad::default();
        for (bit, &c) in mapping.iter().enumerate() {
            pad.buttons |= u16::from(self.has(c)) << bit;
        }
        for (a, &s) in pad.axes.iter_mut().zip(&self.sticks) {
            *a = stick(s);
        }
        pad
    }
}

/// A stick's place, as the console's controller gives it; at rest within a
/// twelfth of its way.
fn stick(v: i16) -> u8 {
    if v.unsigned_abs() < 2700 {
        return 128;
    }
    ((i32::from(v) + 0x8000) >> 8) as u8
}

struct Plugged {
    id: SDL_JoystickID,
    /// The player's it is: the first's (0), the second's.
    seat: Option<usize>,
    gamepad: usize,
    kind: String,
    name: String,
    held: Held,
    hand: Hand,
}

/// What is told of controllers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Heard {
    Move(Move),
    /// One was plugged in, or dropped out: its name, the port it plays on.
    Came(String, Option<usize>),
    Left(String, Option<usize>),
}

type Listener = Box<dyn Fn(Heard) + Send>;

struct State {
    plugged: Vec<Plugged>,
    /// Players here: two, or one for each console linked.
    players: usize,
    /// The kinds and players of those that dropped out, the latest last.
    left: Vec<(String, usize)>,
    /// The port the keyboard and the mouse play on.
    keyboard: usize,
    /// In a room: one player here, on what is port 0 here.
    together: bool,
    mappings: HashMap<String, Mapping>,
    /// What the ports' controllers are to rumble: weak and strong motor.
    rumble: [(u8, u8); PORTS],
    /// Someone plays: read often.
    playing: usize,
    /// The game has the controllers; else menus do.
    in_game: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            plugged: Vec::new(),
            players: TWO,
            left: Vec::new(),
            keyboard: 0,
            together: false,
            mappings: HashMap::new(),
            rumble: Default::default(),
            playing: 0,
            in_game: false,
        }
    }
}

impl State {
    /// The port of a controller, by its place in `plugged`.
    fn port(&self, i: usize) -> Option<usize> {
        if self.together {
            return (i == 0).then_some(0);
        }
        self.plugged[i].seat
    }

    /// One comes: to the player it had before it dropped out, else to one
    /// without. The others keep theirs.
    fn seat_for(&mut self, kind: &str) -> Option<usize> {
        let free = |port: &usize| self.plugged.iter().all(|p| p.seat != Some(*port));
        let first = (0..self.players).find(free);
        let back = self.left.iter().rposition(|(k, _)| k == kind);
        let had = back.map(|i| self.left[i].1).filter(|p| *p < self.players && free(p));
        if let Some(i) = back {
            self.left.remove(i);
        }
        had.or(first)
    }

    /// A game starts: the keyboard and the first controller are the first
    /// player's, the second controller the second's.
    fn usual_seats(&mut self) {
        self.keyboard = 0;
        self.players = TWO;
        self.together = false;
        self.left.clear();
        for (i, p) in self.plugged.iter_mut().enumerate() {
            p.seat = (i < TWO).then_some(i);
        }
    }

    /// As many players from now on: those who came play with the controllers
    /// that had no player, those who are gone leave theirs.
    fn set_players(&mut self, players: usize) {
        let players = players.clamp(TWO, PORTS);
        if players == self.players {
            return;
        }
        self.players = players;
        if self.keyboard >= players {
            self.keyboard = 0;
        }
        for i in 0..self.plugged.len() {
            let seat = self.plugged[i].seat.filter(|&s| s < players);
            let free = |port: &usize| self.plugged.iter().all(|p| p.seat != Some(*port));
            self.plugged[i].seat = seat.or_else(|| (TWO..players).find(free));
        }
    }
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
/// Who hears of moves in menus.
static LISTENER: Mutex<Option<Listener>> = Mutex::new(None);

fn with<T>(f: impl FnOnce(&mut State) -> T) -> T {
    start();
    f(lock(&STATE).get_or_insert_default())
}

/// The controllers plugged in.
pub fn plugged() -> Vec<Controller> {
    with(|s| {
        s.plugged
            .iter()
            .enumerate()
            .map(|(i, p)| Controller {
                id: p.id.0,
                kind: p.kind.clone(),
                name: p.name.clone(),
                port: s.port(i),
            })
            .collect()
    })
}

/// Gives a controller to a player, for this game (two may play as one).
pub fn give(id: u32, port: usize) {
    with(|s| {
        if let Some(p) = s.plugged.iter_mut().find(|p| p.id.0 == id) {
            p.seat = Some(port.min(s.players - 1));
        }
    });
}

/// Gives the keyboard and the mouse to a player, for this game.
pub fn give_keyboard(port: usize) {
    with(|s| s.keyboard = port.min(s.players - 1));
}

/// The port the keyboard and the mouse play on.
pub fn keyboard() -> usize {
    with(|s| if s.together { 0 } else { s.keyboard })
}

/// The players here: two, or one for each console linked.
pub fn players() -> usize {
    with(|s| if s.together { 1 } else { s.players })
}

pub(crate) fn set_players(players: usize) {
    with(|s| s.set_players(players));
}

/// In a room: one player here, whose controller is the first one.
pub(crate) fn together(on: bool) {
    with(|s| s.together = on);
}

/// The buttons' places on a kind of controller (None: the usual ones).
pub fn map(kind: &str, mapping: Option<Mapping>) {
    with(|s| match mapping {
        Some(m) => s.mappings.insert(kind.to_owned(), m),
        None => s.mappings.remove(kind),
    });
}

/// What controllers do in menus, and which come and go, is told to `f`,
/// from their thread.
pub fn listen(f: impl Fn(Heard) + Send + 'static) {
    *lock(&LISTENER) = Some(Box::new(f));
    start();
}

/// Nobody listens any more: once this returns, nothing is told.
pub fn deaf() {
    *lock(&LISTENER) = None;
}

/// Whether the game has the controllers, or menus do: one at a time, and
/// what is held as it changes is neither's until released.
pub fn in_game(on: bool) {
    with(|s| {
        if on && !s.in_game {
            for p in &mut s.plugged {
                p.hand.stale = p.held;
            }
        }
        s.in_game = on;
    });
}

/// What is held on a port's controllers, in the game.
pub fn held(port: usize) -> Pad {
    with(|s| {
        if !s.in_game {
            return Pad::default();
        }
        let usual = usual();
        (0..s.plugged.len())
            .filter(|&i| s.port(i) == Some(port))
            .map(|i| {
                let p = &s.plugged[i];
                let held = p.held.without(&p.hand.stale);
                held.pad(s.mappings.get(&p.kind).unwrap_or(&usual))
            })
            .fold(Pad::default(), Pad::with)
    })
}

/// A control held now on a kind of controller, to choose a button's place.
pub fn pressed(kind: &str) -> Option<Control> {
    with(|s| {
        let held = s.plugged.iter().find(|p| p.kind == kind)?.held;
        (0..32).chain([TRIGGER, TRIGGER + 1]).find(|&c| held.has(c))
    })
}

/// A control's name.
pub fn name(c: Control) -> String {
    const NAMES: [&str; 26] = [
        "Bottom button",
        "Right button",
        "Left button",
        "Top button",
        "Back",
        "Guide",
        "Start",
        "Left stick",
        "Right stick",
        "Left shoulder",
        "Right shoulder",
        "Up",
        "Down",
        "Left",
        "Right",
        "Extra button",
        "Right paddle 1",
        "Left paddle 1",
        "Right paddle 2",
        "Left paddle 2",
        "Touchpad",
        "Extra button 2",
        "Extra button 3",
        "Extra button 4",
        "Extra button 5",
        "Extra button 6",
    ];
    match c {
        TRIGGER => "Left trigger".into(),
        101 => "Right trigger".into(),
        c => NAMES
            .get(usize::from(c))
            .map_or_else(|| format!("Button {c}"), |n| (*n).to_owned()),
    }
}

pub(crate) fn rumble(port: usize, small: u8, large: u8) {
    with(|s| {
        if let Some(r) = s.rumble.get_mut(port) {
            *r = (small, large);
        }
    });
}

/// While it lives, controllers are read often.
pub(crate) struct Playing;

impl Playing {
    pub fn new() -> Self {
        with(|s| {
            s.usual_seats();
            s.playing += 1;
        });
        Self
    }
}

impl Drop for Playing {
    fn drop(&mut self) {
        with(|s| {
            s.playing = s.playing.saturating_sub(1);
            s.rumble = Default::default();
        });
    }
}

/// Starts SDL, once, in the controllers' thread: its loop, which is how it
/// hears of controllers plugged in later, runs only in its first thread.
pub(crate) fn start() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let (started, wait) = mpsc::channel();
        match std::thread::Builder::new()
            .name("controllers".into())
            .spawn(move || watch(&started))
        {
            Ok(_) => _ = wait.recv(),
            Err(e) => tracing::warn!(error = %e, "no controllers"),
        }
    });
}

/// SDL's last error.
#[allow(unsafe_code)]
pub(crate) fn sdl_error() -> String {
    // SAFETY: a string of this thread's, copied at once.
    unsafe { CStr::from_ptr(SDL_GetError()) }.to_string_lossy().into_owned()
}

/// Says once SDL has started, then follows the controllers.
#[allow(unsafe_code)]
fn watch(started: &mpsc::Sender<()>) {
    // SAFETY: constant strings, before anything else of SDL's runs; its loop
    // in its first thread, this one; the gamepads opened here are used in
    // this thread only.
    unsafe {
        // The application's signals are its own.
        SDL_SetHint(SDL_HINT_NO_SIGNAL_HANDLERS, c"1".as_ptr());
        // SDL has no window here: it would take us for never focused.
        SDL_SetHint(SDL_HINT_JOYSTICK_ALLOW_BACKGROUND_EVENTS, c"1".as_ptr());
        SDL_SetAppMetadata(c"Texel".as_ptr(), std::ptr::null(), std::ptr::null());
        SDL_InitSubSystem(SDL_INIT_EVENTS);
        _ = started.send(());
        if !SDL_InitSubSystem(SDL_INIT_GAMEPAD) {
            tracing::warn!(error = sdl_error(), "no controllers");
            return;
        }
        let mut rumbling = [(0, 0); PORTS];
        let mut rumbled = Instant::now();
        loop {
            // Nobody reads the events: the controllers are, below.
            SDL_PumpEvents();
            SDL_FlushEvents(SDL_EVENT_FIRST.0, SDL_EVENT_LAST.0);
            SDL_UpdateGamepads();
            let ids = gamepads();
            let mut state = lock(&STATE);
            let s = state.get_or_insert_default();
            let mut heard = Vec::new();
            while let Some(i) = s.plugged.iter().position(|p| !ids.contains(&p.id)) {
                let port = s.port(i);
                let p = s.plugged.remove(i);
                SDL_CloseGamepad(p.gamepad as *mut SDL_Gamepad);
                if let Some(seat) = p.seat {
                    s.left.push((p.kind, seat));
                }
                heard.push(Heard::Left(p.name, port));
            }
            for id in ids {
                if s.plugged.iter().any(|p| p.id == id) {
                    continue;
                }
                let gamepad = SDL_OpenGamepad(id);
                if gamepad.is_null() {
                    continue;
                }
                let name = SDL_GetGamepadName(gamepad);
                let guid = SDL_GetGamepadGUIDForID(id);
                let kind: String = guid.data.iter().map(|b| format!("{b:02x}")).collect();
                let name = if name.is_null() {
                    "Controller".into()
                } else {
                    CStr::from_ptr(name).to_string_lossy().into_owned()
                };
                let seat = s.seat_for(&kind);
                s.plugged.push(Plugged {
                    id,
                    seat,
                    gamepad: gamepad as usize,
                    kind,
                    name: name.clone(),
                    held: Held::default(),
                    hand: Hand::default(),
                });
                heard.push(Heard::Came(name, s.port(s.plugged.len() - 1)));
            }
            let menus = !s.in_game;
            for p in &mut s.plugged {
                let gamepad = p.gamepad as *mut SDL_Gamepad;
                let axis = |a| SDL_GetGamepadAxis(gamepad, a);
                p.held = Held {
                    buttons: (0..26)
                        .filter(|&b| SDL_GetGamepadButton(gamepad, SDL_GamepadButton(b)))
                        .fold(0, |m, b| m | 1 << b),
                    triggers: [
                        axis(SDL_GAMEPAD_AXIS_LEFT_TRIGGER),
                        axis(SDL_GAMEPAD_AXIS_RIGHT_TRIGGER),
                    ],
                    sticks: [
                        axis(SDL_GAMEPAD_AXIS_LEFTX),
                        axis(SDL_GAMEPAD_AXIS_LEFTY),
                        axis(SDL_GAMEPAD_AXIS_RIGHTX),
                        axis(SDL_GAMEPAD_AXIS_RIGHTY),
                    ],
                };
                let stale = &mut p.hand.stale;
                stale.buttons &= p.held.buttons;
                for (s, t) in stale.triggers.iter_mut().zip(p.held.triggers) {
                    if t < 4000 {
                        *s = 0;
                    }
                }
                heard.extend(
                    p.hand
                        .moves(&p.held, menus, Instant::now())
                        .into_iter()
                        .map(Heard::Move),
                );
            }
            // Rumble lasts two seconds at most: asked again meanwhile.
            let again = rumbled.elapsed() > Duration::from_secs(1);
            if again {
                rumbled = Instant::now();
            }
            for port in 0..PORTS {
                let want = s.rumble[port];
                let asked = want != rumbling[port] || (again && want != (0, 0));
                for i in (0..s.plugged.len()).filter(|&i| asked && s.port(i) == Some(port)) {
                    let gamepad = s.plugged[i].gamepad as *mut SDL_Gamepad;
                    let level = |v: u8| u16::from(v) * 257;
                    SDL_RumbleGamepad(gamepad, level(want.1), level(want.0), 2000);
                }
                rumbling[port] = want;
            }
            let pause = if s.playing > 0 { 2 } else { 30 };
            drop(state);
            if !heard.is_empty()
                && let Some(f) = &*lock(&LISTENER)
            {
                heard.into_iter().for_each(f);
            }
            std::thread::sleep(Duration::from_millis(pause));
        }
    }
}

#[allow(unsafe_code)]
fn gamepads() -> Vec<SDL_JoystickID> {
    let mut n = 0;
    // SAFETY: a list of `n`, ours to free.
    unsafe {
        let list = SDL_GetGamepads(&raw mut n);
        if list.is_null() {
            return Vec::new();
        }
        let ids = std::slice::from_raw_parts(list, usize::try_from(n).unwrap_or(0)).to_vec();
        SDL_free(list.cast());
        ids
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_usual_places() {
        let m = usual();
        let held = |buttons: u32, triggers| Held {
            buttons,
            triggers,
            sticks: [0, 1000, i16::MAX, i16::MIN],
        };
        // The bottom button is Cross, the left trigger L2.
        let pad = held(1, [20_000, 0]).pad(&m);
        assert_eq!(pad.buttons, 1 << 14 | 1 << 8);
        assert_eq!(pad.axes, [128, 128, 255, 0]);
        assert_eq!(held(1 << 11, [0, 20_000]).pad(&m).buttons, 1 << 4 | 1 << 9);
    }

    #[test]
    fn controllers_keep_their_players() {
        let plugged = |id, kind: &str, seat| Plugged {
            id: SDL_JoystickID(id),
            seat,
            gamepad: 0,
            kind: kind.into(),
            name: String::new(),
            held: Held::default(),
            hand: Hand::default(),
        };
        let mut s = State::default();
        let come = |s: &mut State, id, kind: &str| {
            let seat = s.seat_for(kind);
            s.plugged.push(plugged(id, kind, seat));
            seat
        };
        assert_eq!(come(&mut s, 1, "a"), Some(0));
        assert_eq!(come(&mut s, 2, "b"), Some(1));
        assert_eq!(come(&mut s, 3, "b"), None);
        // The first drops out: the second is still the second player's.
        let p = s.plugged.remove(0);
        s.left.push((p.kind, p.seat.unwrap()));
        assert_eq!(s.port(0), Some(1));
        // Back, it is the first's again.
        assert_eq!(come(&mut s, 4, "a"), Some(0));
        // Both, dropped, find their own again, whichever comes first.
        s.plugged.clear();
        s.left = vec![("a".into(), 0), ("b".into(), 1)];
        assert_eq!(come(&mut s, 5, "b"), Some(1));
        assert_eq!(come(&mut s, 6, "a"), Some(0));
        // Four consoles linked: those without a player play too.
        s.plugged.push(plugged(7, "c", None));
        s.set_players(4);
        assert_eq!(s.port(2), Some(2));
        assert_eq!(come(&mut s, 8, "c"), Some(3));
        s.keyboard = 3;
        s.set_players(2);
        assert_eq!([s.port(0), s.port(2), s.port(3)], [Some(1), None, None]);
        assert_eq!(s.keyboard, 0);
        // In a room, the first plays, alone.
        s.together = true;
        assert_eq!([s.port(0), s.port(1)], [Some(0), None]);
        // Another game: in order.
        s.usual_seats();
        assert_eq!([s.port(0), s.port(1)], [Some(0), Some(1)]);
    }

    #[test]
    fn menus_are_walked_through() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let held = |buttons: &[SDL_GamepadButton], y| Held {
            buttons: buttons.iter().fold(0, |m, b| m | 1 << b.0),
            sticks: [0, y, 0, 0],
            ..Held::default()
        };
        let mut h = Hand::default();
        // A press moves once, then again while held.
        let down = held(&[], 30_000);
        assert_eq!(h.moves(&down, true, at(0)), [Move::Down]);
        assert_eq!(h.moves(&down, true, at(300)), []);
        assert_eq!(h.moves(&down, true, at(410)), [Move::Down]);
        assert_eq!(h.moves(&down, true, at(450)), []);
        assert_eq!(h.moves(&held(&[], 5000), true, at(500)), []);
        let cross = held(&[SDL_GAMEPAD_BUTTON_SOUTH], 0);
        assert_eq!(h.moves(&cross, true, at(600)), [Move::Accept]);
        assert_eq!(h.moves(&cross, true, at(5000)), []);
        // In a game, only the menu's: Guide, or Select and Start a while.
        assert_eq!(h.moves(&down, false, at(6000)), []);
        assert_eq!(
            h.moves(&held(&[SDL_GAMEPAD_BUTTON_GUIDE], 0), false, at(6100)),
            [Move::Menu]
        );
        let both = held(&[SDL_GAMEPAD_BUTTON_BACK, SDL_GAMEPAD_BUTTON_START], 0);
        assert_eq!(h.moves(&both, false, at(7000)), []);
        assert_eq!(h.moves(&both, false, at(8100)), [Move::Menu]);
        assert_eq!(h.moves(&both, true, at(9200)), []);
    }

    #[test]
    fn what_a_menu_had_held_is_not_the_games() {
        let held = |buttons| Held {
            buttons,
            triggers: [20_000, 0],
            ..Held::default()
        };
        let pad = held(0b11).without(&held(0b01)).pad(&usual());
        // Cross and L2 stay out, Circle is in.
        assert_eq!(pad.buttons, 1 << 13);
    }

    #[test]
    fn the_keyboard_adds_to_a_controller() {
        let a = Pad {
            buttons: 1,
            axes: [128, 0, 130, 128],
        };
        let b = Pad {
            buttons: 2,
            axes: [255, 128, 128, 128],
        };
        assert_eq!(
            a.with(b),
            Pad {
                buttons: 3,
                axes: [255, 0, 130, 128]
            }
        );
    }
}
