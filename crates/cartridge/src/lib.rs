//! Consoles played from cartridges, for whatever shows them (the browser's
//! module, the desktop app): one interface whichever the console, with what
//! surrounds a game: its saves and its clock, going back in time, the states
//! rooms go back to, and others linked to the first console.

mod gb;
mod gba;
mod nes;
mod past;
mod saves;
mod snes;

use std::sync::Arc;

use past::Past;
use saves::{Saves, WorldTime};

/// The consoles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Any Game Boy but the Advance: which one, `Start` and the cartridge
    /// say.
    Gb,
    Gba,
    Nes,
    Snes,
}

impl Kind {
    /// By the name the library gives the console.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "gb" | "gbc" => Some(Self::Gb),
            "gba" => Some(Self::Gba),
            "nes" => Some(Self::Nes),
            "snes" => Some(Self::Snes),
            _ => None,
        }
    }
}

/// How a console starts.
#[derive(Clone, Debug, Default)]
pub struct Start {
    /// A Game Boy: the one an old game is played on.
    pub look: Look,
    /// The console's own start (its boot ROM, or BIOS); for a Super
    /// Nintendo, the program of the cartridge's chip (`program_needed`),
    /// empty when a room's host is to send it.
    pub boot: Option<Vec<u8>>,
    /// The game's file's: a console's region may be told by it alone.
    pub name: String,
    /// Where the player is, in seconds east of Greenwich: some cartridges'
    /// clocks show the time there.
    pub zone: i32,
    /// A Nintendo 64 without its Expansion Pak.
    pub small: bool,
}

/// What a game for the first Game Boy looks like.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Look {
    #[default]
    Greens,
    Greys,
    /// In a Game Boy Color.
    Color,
    /// In a Super Nintendo's adapter.
    Super,
}

impl Look {
    pub fn from_name(name: &str) -> Self {
        match name {
            "greys" => Self::Greys,
            "color" => Self::Color,
            "super" => Self::Super,
            _ => Self::Greens,
        }
    }
}

/// What a cartridge has beyond its game, for the player to be offered it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Senses {
    /// Feels how it is held.
    pub tilt: bool,
    /// Has a camera.
    pub camera: bool,
    /// A printer can be plugged in.
    pub printer: bool,
    /// So many others can be linked.
    pub links: u8,
    /// They can be without a cartridge: the first sends them a game.
    pub bare: bool,
    /// Takes cheat codes.
    pub codes: bool,
    /// Feels how fast it is turned.
    pub gyro: bool,
    /// Sees how strong the sun is.
    pub light: bool,
    /// A light gun can be plugged in.
    pub zapper: bool,
    /// Any `Pointer` can be plugged in.
    pub pointers: bool,
    /// The one this game is played with, when it is not a controller.
    pub made_for: Option<Pointer>,
    /// Up to four play it, each with a controller, on one console.
    pub four: bool,
    /// Others can be linked by wireless adapters as well.
    pub wireless: bool,
    /// Reads cards with dot codes.
    pub cards: bool,
    /// Its controllers have sticks (`set_sticks`).
    pub sticks: bool,
    /// Its controllers take paks: the one this game is best played with.
    pub pak: Option<&'static str>,
    /// What is linked is not a console but a Game Boy's cartridge, and this
    /// game reads them.
    pub transfer: bool,
}

/// What the Super Nintendo takes in a controller's place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pointer {
    Mouse,
    /// Light guns.
    SuperScope,
    Justifier,
}

impl Pointer {
    const NAMES: [(Self, &'static str); 3] = [
        (Self::Mouse, "mouse"),
        (Self::SuperScope, "scope"),
        (Self::Justifier, "justifier"),
    ];

    pub fn from_name(name: &str) -> Option<Self> {
        Self::NAMES.iter().find(|(_, n)| *n == name).map(|(p, _)| *p)
    }

    pub fn name(self) -> &'static str {
        Self::NAMES.iter().find(|(p, _)| *p == self).map_or("", |(_, n)| n)
    }
}

/// A light gun: where on the picture it points, or away from it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Gun {
    pub at: Option<(u8, u8)>,
    pub trigger: bool,
    /// Its second button (the Super Scope's).
    pub second: bool,
}

/// The controllers' buttons as every part of Texel passes them (a
/// PlayStation's).
pub mod pad {
    pub const SELECT: u16 = 1 << 0;
    pub const L3: u16 = 1 << 1;
    pub const R3: u16 = 1 << 2;
    pub const START: u16 = 1 << 3;
    pub const UP: u16 = 1 << 4;
    pub const RIGHT: u16 = 1 << 5;
    pub const DOWN: u16 = 1 << 6;
    pub const LEFT: u16 = 1 << 7;
    pub const L2: u16 = 1 << 8;
    pub const R2: u16 = 1 << 9;
    pub const L1: u16 = 1 << 10;
    pub const R1: u16 = 1 << 11;
    pub const TRIANGLE: u16 = 1 << 12;
    pub const CIRCLE: u16 = 1 << 13;
    pub const CROSS: u16 = 1 << 14;
    pub const SQUARE: u16 = 1 << 15;
}

/// Controllers at most: one for each console linked.
pub const PORTS: usize = 4;

pub type Result<T> = std::result::Result<T, String>;

/// A console, or several linked (`k`: which one). Given the same, it does the
/// same, on any computer.
pub trait Core {
    /// How many.
    fn count(&self) -> usize {
        1
    }
    /// Frames between two of the states kept to go back to.
    fn kept_every(&self) -> u32 {
        6
    }

    /// Its states are too heavy to keep each frame: rooms wait for every
    /// input instead of going back (rollback).
    fn is_heavy(&self) -> bool {
        false
    }

    /// As what it is, for what only its own module asks of it.
    fn own(&mut self) -> Option<&mut dyn std::any::Any> {
        None
    }

    /// How it runs, for diagnostics.
    fn about(&self) -> String {
        String::new()
    }

    /// Frames a second.
    fn rate(&self) -> f64;
    fn run_frame(&mut self);
    /// The last picture's width and height, and its pixels (RGBA).
    fn size(&self, k: usize) -> (usize, usize);
    fn frame(&self, k: usize) -> Vec<u8>;
    /// A pixel's width, its height being 1.
    fn pixel(&self) -> f64 {
        1.0
    }
    /// Its sound since last asked: 44.1 kHz, left and right.
    fn take_audio(&mut self, k: usize) -> Vec<i16>;
    /// The buttons held on each controller (`pad`).
    fn press(&mut self, pads: [u16; PORTS]);
    /// A controller's sticks: the left one, the right one, each from 0 to
    /// 255, right and down.
    fn set_sticks(&mut self, _port: usize, _sticks: [u8; 4]) {}
    /// Whether a controller is plugged in.
    fn set_present(&mut self, _port: usize, _there: bool) {}
    /// What is plugged in a controller: "memory", "rumble" or "none".
    fn set_pak(&mut self, _port: usize, _name: &str) {}
    /// The next one linked is this controller's (a cartridge in its Transfer
    /// Pak), or the first without one.
    fn place_next(&mut self, _port: usize) {}
    fn reset(&mut self);
    /// The first console alone: the host's, in a room, where each member has
    /// one.
    fn reset_first(&mut self) {
        self.reset();
    }
    fn rumble(&self, _k: usize) -> bool {
        false
    }

    fn senses(&self) -> Senses {
        Senses::default()
    }
    /// Held to the left and up, from -1 to 1 (or turned to the left so
    /// fast).
    fn set_tilt(&mut self, _k: usize, _left: f32, _up: f32) {}
    /// What its camera sees: 128 by 112, from black to white.
    fn set_view(&mut self, _k: usize, _view: &[u8]) {}
    /// The sun on its sensor, from night to noon.
    fn set_light(&mut self, _light: u8) {}
    /// The gun plugged in, if one is.
    fn set_gun(&mut self, _gun: Option<Gun>) {}
    /// Plugs one in a controller's place; None: controllers only.
    fn point_with(&mut self, _pointer: Option<Pointer>) {}
    /// The mouse plugged in moved so far since last told, and its left and
    /// right buttons.
    fn move_mouse(&mut self, _right: i16, _down: i16, _buttons: [bool; 2]) {}
    fn plug_printer(&mut self, _on: bool) {}
    /// The next strip of paper: 160 dots a line, 0 (white) to 3.
    fn take_print(&mut self) -> Option<Vec<u8>> {
        None
    }
    /// Colours chosen while it runs.
    fn set_look(&mut self, _look: Look) {}
    /// The codes of a name; why not, if they cannot be.
    fn check_code(&self, _code: &str) -> Result<()> {
        Err("there are no codes for this console".to_owned())
    }
    /// The same of a list, where one may change how the others are read.
    fn check_codes(&self, all: &[&str]) -> Vec<Result<()>> {
        all.iter().map(|code| self.check_code(code)).collect()
    }
    /// The codes from now on, each checked before.
    fn set_codes(&mut self, _codes: &[&str]) {}

    /// Whether one of the consoles reads cards with dot codes: it can change
    /// as others are linked.
    fn takes_cards(&self) -> bool {
        false
    }
    /// Cards for it, from a file or a picture (a `.pgm`) of them.
    fn show_cards(&mut self, _file: &[u8]) -> Result<()> {
        Err("this console reads no cards".to_owned())
    }

    /// Links one more console, with this cartridge (empty: none).
    fn plug(&mut self, _rom: &[u8], _look: Look) -> Result<()> {
        Err("this console cannot be linked to another".to_owned())
    }
    /// Takes one away, not the first: those after it move up.
    fn unplug(&mut self, _k: usize) {}
    /// Those linked have wireless adapters in place of the cable.
    fn set_wireless(&mut self, _on: bool) {}
    fn is_wireless(&self) -> bool {
        false
    }

    fn has_battery(&self, k: usize) -> bool;
    /// What the cartridge keeps, its clock at `now` (Unix, seconds).
    fn battery(&mut self, k: usize, now: u64) -> Vec<u8>;
    fn battery_size(&self, k: usize) -> usize;
    fn is_battery_size(&self, k: usize, len: usize) -> bool;
    fn set_battery(&mut self, k: usize, data: &[u8], now: u64) -> Result<()>;
    /// Whether the game wrote to it since last asked.
    fn take_written(&mut self, k: usize) -> bool;

    /// Whether any cartridge has a clock.
    fn has_clock(&self) -> bool {
        false
    }
    /// The time where the player is (seconds since 1970), for the clocks
    /// that start from it.
    fn set_time(&mut self, _local: u64) {}
    fn hold_clock(&mut self, _held: bool) {}
    fn skip_clock(&mut self, _seconds: u64) {}

    fn save_state(&mut self) -> Vec<u8>;
    /// One of as many consoles, with the same cartridges.
    fn load_state(&mut self, data: &[u8]) -> Result<()>;
}

pub fn open(kind: Kind, rom: &[u8], start: &Start) -> Result<Box<dyn Core>> {
    match kind {
        Kind::Gb => Ok(Box::new(gb::Gb::new(rom, start)?)),
        Kind::Gba => Ok(Box::new(gba::Gba::new(rom, start)?)),
        Kind::Nes => Ok(Box::new(nes::Nes::new(rom, start)?)),
        Kind::Snes => Ok(Box::new(snes::Snes::new(rom, start)?)),
    }
}

/// What a game needs of the library beside its own file, by its name there:
/// the program of a chip in its cartridge. It may do without, or not.
pub fn program_needed(kind: Kind, rom: &[u8]) -> Option<&'static str> {
    (kind == Kind::Snes).then(|| snes::program_needed(rom)).flatten()
}

/// Whether a file may be what this game saves: why, when it is not.
pub fn check_save(kind: Kind, rom: &[u8], save: &[u8]) -> Result<()> {
    check_save_of(&*open(kind, rom, &Start::default())?, save)
}

/// The same, of a console that has the game.
pub fn check_save_of(core: &dyn Core, save: &[u8]) -> Result<()> {
    if !core.has_battery(0) {
        return Err("this game saves nothing in its cartridge".to_owned());
    }
    if !core.is_battery_size(0, save.len()) {
        // (Some games' chip, and so its size, is only known once it is used.)
        return Err(format!(
            "not a save of this game: a file of {} bytes does not fit its cartridge",
            save.len()
        ));
    }
    Ok(())
}

/// Of a game for the Game Boy Color, or for both.
pub fn is_for_color(rom: &[u8]) -> Result<bool> {
    Ok(texel_gb::Header::read(rom).map_err(|e| e.to_string())?.cgb)
}

/// Before the state of linked consoles: then how many beside the first, and
/// which (`prepare`'s ids).
const LINKED: &[u8; 8] = b"TXLINK\0\x02";

/// Which console the player sees and hears.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shown {
    One(usize),
    /// Two side by side, more in two rows; the first is heard.
    All,
}

/// Another console's cartridge, ready to be linked.
struct Other {
    id: u32,
    rom: Vec<u8>,
    look: Look,
}

/// A game being played.
pub struct Machine {
    core: Box<dyn Core>,
    held: [u16; PORTS],
    time: WorldTime,
    /// Of each console.
    saves: Vec<Saves>,
    past: Past,
    /// At hand, and those linked now.
    others: Vec<Arc<Other>>,
    linked: Vec<Arc<Other>>,
    shown: Shown,
    /// In a room: nothing of this computer's own counts.
    together: bool,
    /// The states a room goes back to, by slot.
    kept: Vec<Option<Vec<u8>>>,
}

impl Machine {
    /// `now`: the world's time, here and below (Unix, ms).
    pub fn new(kind: Kind, rom: &[u8], start: &Start, now: f64) -> Result<Self> {
        Ok(Self::with(open(kind, rom, start)?, start, now))
    }

    /// Around a console of another crate: the Nintendo 64, larger than all
    /// those here, is in one of its own (and so are its bindings).
    pub fn with(mut core: Box<dyn Core>, start: &Start, now: f64) -> Self {
        core.set_time(((now / 1000.0) as u64).saturating_add_signed(i64::from(start.zone)));
        Self {
            core,
            held: [0; PORTS],
            time: WorldTime::new(now),
            saves: vec![Saves::default()],
            past: Past::default(),
            others: Vec::new(),
            linked: Vec::new(),
            shown: Shown::One(0),
            together: false,
            kept: Vec::new(),
        }
    }

    pub fn core(&self) -> &dyn Core {
        &*self.core
    }

    pub fn core_mut(&mut self) -> &mut dyn Core {
        &mut *self.core
    }

    pub fn run_frame(&mut self, now: f64) {
        if self.together {
            self.time.by_frames(&mut *self.core);
        } else {
            if self.past.frame(self.core.kept_every()) {
                let state = self.save_state();
                self.past.keep(state);
            }
            self.time.before_frame(&mut *self.core, now);
        }
        self.core.run_frame();
    }

    /// How long to show what `rewind` goes back to, in milliseconds: three
    /// times as fast as it was played.
    pub fn rewind_pause(&self) -> f64 {
        f64::from(self.core.kept_every()) * 1000.0 / 180.0
    }

    /// Goes back a tenth of a second (or as `kept_every` has it), and shows
    /// it. False: no further.
    pub fn rewind(&mut self) -> bool {
        let Some(state) = self.past.back() else { return false };
        if self.load_state(&state).is_err() {
            return false;
        }
        // For its picture, without a sound.
        self.core.run_frame();
        for k in 0..self.core.count() {
            self.core.take_audio(k);
        }
        true
    }

    pub fn press(&mut self, port: usize, pressed: u16) {
        if let Some(held) = self.held.get_mut(port) {
            *held = pressed;
        }
        self.core.press(self.held);
    }

    pub fn size(&self) -> (usize, usize) {
        match self.shown() {
            Shown::One(k) => self.core.size(k),
            Shown::All => {
                let (w, h) = self.place();
                (2 * w, h * self.core.count().div_ceil(2))
            }
        }
    }

    /// Each one's place, with all shown.
    fn place(&self) -> (usize, usize) {
        (0..self.core.count())
            .map(|k| self.core.size(k))
            .fold((0, 0), |(w, h), (w2, h2)| (w.max(w2), h.max(h2)))
    }

    fn shown(&self) -> Shown {
        match self.shown {
            _ if self.core.count() == 1 => Shown::One(0),
            Shown::One(k) if k >= self.core.count() => Shown::All,
            shown => shown,
        }
    }

    pub fn frame(&self) -> Vec<u8> {
        if let Shown::One(k) = self.shown() {
            return self.core.frame(k);
        }
        let ((width, height), (wide, tall)) = (self.size(), self.place());
        let mut out = [0, 0, 0, 0xFF].repeat(width * height);
        for k in 0..self.core.count() {
            let (w, h) = self.core.size(k);
            let left = k % 2 * wide + (wide - w) / 2;
            let top = k / 2 * tall + (tall - h) / 2;
            for (y, line) in self.core.frame(k).chunks_exact(4 * w).enumerate() {
                let at = 4 * ((top + y) * width + left);
                out[at..at + 4 * w].copy_from_slice(line);
            }
        }
        out
    }

    pub fn take_audio(&mut self) -> Vec<i16> {
        let heard = match self.shown() {
            Shown::One(k) => k,
            Shown::All => 0,
        };
        let mut sound = Vec::new();
        for k in 0..self.core.count() {
            let of = self.core.take_audio(k);
            if k == heard {
                sound = of;
            }
        }
        sound
    }

    pub fn show(&mut self, shown: Shown) {
        self.shown = shown;
    }

    /// In a room, or alone again.
    pub fn set_together(&mut self, on: bool) {
        self.together = on;
        if on {
            self.past = Past::default();
        }
    }

    // Other consoles.

    /// Keeps another console's cartridge at hand (empty: it has none), under
    /// an `id` of its own: for `plug`, or for a state that has it.
    pub fn prepare(&mut self, id: u32, rom: Vec<u8>, look: Look) {
        self.forget(id);
        self.others.push(Arc::new(Other { id, rom, look }));
    }

    /// It is not needed any more, but where it is linked.
    pub fn forget(&mut self, id: u32) {
        self.others.retain(|o| o.id != id);
    }

    /// Links the console prepared as `id`, with what its cartridge has kept.
    pub fn plug(&mut self, id: u32, save: &[u8]) -> Result<()> {
        let Some(other) = self.others.iter().find(|o| o.id == id).cloned() else {
            return Err("this cartridge is not here".to_owned());
        };
        if self.linked.iter().any(|o| o.id == id) {
            return Err("this console is linked already".to_owned());
        }
        self.add(other)?;
        let k = self.linked.len();
        if !save.is_empty()
            && let Err(e) = self.core.set_battery(k, save, self.time.seconds())
        {
            self.cut(k);
            return Err(e);
        }
        self.past = Past::default();
        self.core.press(self.held);
        Ok(())
    }

    fn add(&mut self, other: Arc<Other>) -> Result<()> {
        if self.linked.len() >= self.core.senses().links.into() {
            return Err("no more consoles can be linked to this one".to_owned());
        }
        self.core.plug(&other.rom, other.look)?;
        self.linked.push(other);
        self.saves.push(Saves::default());
        Ok(())
    }

    /// Takes the `k`th away.
    fn cut(&mut self, k: usize) {
        self.core.unplug(k);
        self.linked.remove(k - 1);
        self.saves.remove(k);
    }

    /// Takes the one linked as `id` away: those after it move up.
    pub fn unplug(&mut self, id: u32) {
        let Some(k) = self.linked.iter().position(|o| o.id == id) else {
            return;
        };
        self.cut(k + 1);
        self.past = Past::default();
        self.core.press(self.held);
    }

    /// Wireless adapters link them, or the cable.
    pub fn set_wireless(&mut self, on: bool) {
        self.core.set_wireless(on);
        self.past = Past::default();
    }

    pub fn is_wireless(&self) -> bool {
        self.core.is_wireless()
    }

    /// The ids of those linked, from the second console on.
    pub fn linked(&self) -> Vec<u32> {
        self.linked.iter().map(|o| o.id).collect()
    }

    /// Links these, and no others: those there already stay as they are.
    fn relink(&mut self, others: Vec<Arc<Other>>) -> Result<()> {
        let same = |a: &[Arc<Other>], b: &[Arc<Other>]| a.iter().zip(b).take_while(|(a, b)| Arc::ptr_eq(a, b)).count();
        // (One in between that left.)
        for k in (1..=self.linked.len()).rev() {
            if !others.iter().any(|o| Arc::ptr_eq(o, &self.linked[k - 1])) {
                self.cut(k);
            }
        }
        for k in (1 + same(&self.linked, &others)..=self.linked.len()).rev() {
            self.cut(k);
        }
        for other in others.into_iter().skip(self.linked.len()) {
            self.add(other)?;
        }
        Ok(())
    }

    pub fn is_linked(&self) -> bool {
        !self.linked.is_empty()
    }

    // What the cartridges keep.

    pub fn load_save(&mut self, k: usize, data: &[u8]) -> Result<()> {
        self.core.set_battery(k, data, self.time.seconds())
    }

    /// A cartridge's memory, to be kept, if the game wrote to it: once it is
    /// done writing, or it has been a while; at once when `now`. To be asked
    /// every few seconds.
    pub fn take_save(&mut self, k: usize, now: bool) -> Option<Vec<u8>> {
        if k >= self.saves.len() {
            return None;
        }
        let written = self.core.take_written(k);
        self.saves[k]
            .due(written, now)
            .then(|| self.core.battery(k, self.time.seconds()))
    }

    // States.

    /// The consoles', then the world's time their clocks show.
    pub fn save_state(&mut self) -> Vec<u8> {
        let mut state = Vec::new();
        if self.is_linked() {
            state.extend(LINKED);
            state.push(self.linked.len() as u8);
            state.extend(self.linked.iter().flat_map(|o| o.id.to_le_bytes()));
        }
        state.extend(self.core.save_state());
        state.extend(self.time.shown().to_le_bytes());
        state
    }

    /// The ids in a state, and the consoles'.
    fn split(state: &[u8]) -> Option<(Vec<u32>, &[u8])> {
        let Some(rest) = state.strip_prefix(LINKED) else {
            return Some((Vec::new(), state));
        };
        let (count, rest) = rest.split_first()?;
        let (ids, rest) = rest.split_at_checked(4 * usize::from(*count))?;
        let ids = ids.as_chunks().0.iter().map(|id| u32::from_le_bytes(*id)).collect();
        Some((ids, rest))
    }

    pub fn load_state(&mut self, data: &[u8]) -> Result<()> {
        let (state, time) = data.split_last_chunk::<8>().unwrap_or((data, &[0; 8]));
        let (ids, state) = Self::split(state).ok_or("a damaged state")?;
        if ids == self.linked() {
            self.core.load_state(state)?;
        } else {
            let find = |id: &u32| self.linked.iter().chain(&self.others).find(|o| o.id == *id).cloned();
            let Some(others) = ids.iter().map(find).collect::<Option<Vec<_>>>() else {
                return Err("this state is of other linked consoles".to_owned());
            };
            for k in 1..self.saves.len() {
                let written = self.core.take_written(k);
                self.saves[k].note(written);
            }
            // (Put back if it does not load.)
            let (before, were) = (self.core.save_state(), self.linked.clone());
            if let Err(e) = self.relink(others).and_then(|()| self.core.load_state(state)) {
                self.relink(were)?;
                self.core.load_state(&before)?;
                return Err(e);
            }
            self.core.press(self.held);
        }
        // The clock catches up with the time gone by since, at the next
        // frame.
        self.time.set(f64::from_le_bytes(*time));
        Ok(())
    }

    /// For a room's members to compare theirs.
    pub fn checksum(&mut self) -> u32 {
        checksum(&self.core.save_state())
    }

    /// Keeps the state now in a room's `slot`.
    pub fn keep(&mut self, slot: usize) {
        if self.kept.len() <= slot {
            self.kept.resize(slot + 1, None);
        }
        self.kept[slot] = Some(self.save_state());
    }

    /// Back to the one kept there.
    pub fn back_to(&mut self, slot: usize) -> Result<()> {
        let Some(state) = self.kept.get_mut(slot).and_then(Option::take) else {
            return Err("no state kept there".to_owned());
        };
        let done = self.load_state(&state);
        self.kept[slot] = Some(state);
        done
    }

    /// `checksum` of the one kept there.
    pub fn kept_checksum(&self, slot: usize) -> Option<u32> {
        let state = self.kept.get(slot)?.as_ref()?;
        let (_, state) = Self::split(state)?;
        Some(checksum(&state[..state.len() - 8]))
    }

    /// Applies cheat codes, one a line, those of a name in a block (`name`,
    /// then its lines); gives back those refused, with why.
    pub fn set_codes(&mut self, blocks: &str) -> Vec<(String, String)> {
        let mut refused = Vec::new();
        let mut all = Vec::new();
        let (names, codes): (Vec<&str>, Vec<&str>) = blocks
            .split("\n\n")
            .filter(|b| !b.trim().is_empty())
            .map(|block| block.split_once('\n').unwrap_or((block, "")))
            .unzip();
        for ((name, lines), checked) in names.into_iter().zip(&codes).zip(self.core.check_codes(&codes)) {
            // (Behind when it applies, which is always here.)
            let name = name.rsplit('\t').next().unwrap_or(name);
            match checked {
                Ok(()) => all.push(*lines),
                Err(why) => refused.push((name.to_owned(), why)),
            }
        }
        self.core.set_codes(&all);
        refused
    }
}

fn checksum(state: &[u8]) -> u32 {
    // FNV-1a, by words of 8 bytes.
    let (words, rest) = state.as_chunks::<8>();
    let hash = words
        .iter()
        .map(|w| u64::from_le_bytes(*w))
        .chain(rest.iter().map(|&b| u64::from(b)))
        .fold(0xCBF2_9CE4_8422_2325, |h: u64, w| {
            (h ^ w).wrapping_mul(0x0100_0000_01B3).rotate_left(23)
        });
    (hash ^ hash >> 32) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A loop, in a cartridge with memory and a clock.
    pub fn clock_rom() -> Vec<u8> {
        let mut rom = vec![0; 0x8000];
        rom[0x100..0x104].copy_from_slice(&[0, 0xC3, 0x50, 0x01]);
        rom[0x150..0x152].copy_from_slice(&[0x18, 0xFE]);
        rom[0x147] = 0x10;
        rom[0x149] = 2;
        rom
    }

    fn machine() -> Machine {
        Machine::new(Kind::Gb, &clock_rom(), &Start::default(), 1e12).unwrap()
    }

    #[test]
    fn two_linked() {
        let mut a = machine();
        assert_eq!(a.size(), (160, 144));
        assert!(a.plug(1, &[]).is_err());
        a.run_frame(1e12);
        let alone = a.save_state();
        a.prepare(1, clock_rom(), Look::Greys);
        a.plug(1, &[7; 0x2000]).unwrap();
        a.show(Shown::All);
        assert_eq!(a.size(), (320, 144));
        assert_eq!(a.frame().len(), 4 * 320 * 144);
        a.run_frame(1e12);
        assert!(a.core_mut().battery(1, 0).starts_with(&[7; 32]));
        // Another member's, which has the cartridge at hand.
        let both = a.save_state();
        let mut b = machine();
        assert!(b.load_state(&both).is_err());
        b.prepare(1, clock_rom(), Look::Greys);
        b.load_state(&both).unwrap();
        assert!(b.is_linked());
        for m in [&mut a, &mut b] {
            m.set_together(true);
        }
        for n in 0..30 {
            a.run_frame(1e12);
            b.run_frame(2e12 + f64::from(n));
        }
        assert_eq!(a.checksum(), b.checksum());
        // Alone again.
        a.load_state(&alone).unwrap();
        assert!(!a.is_linked());
        assert_eq!(a.save_state(), alone);
        b.unplug(1);
        assert_eq!(b.size(), (160, 144));
    }

    /// A loop, on the NES.
    fn nes_rom() -> Vec<u8> {
        let mut rom = b"NES\x1a\x02\x01\x02\0".to_vec();
        rom.resize(16 + 0x8000 + 0x2000, 0);
        rom[16..19].copy_from_slice(&[0x4C, 0x00, 0x80]);
        rom[16 + 0x7FFC..16 + 0x7FFE].copy_from_slice(&[0x00, 0x80]);
        rom
    }

    #[test]
    fn a_nes_of_the_games_region() {
        let on = |name: &str| {
            let start = Start {
                name: name.to_owned(),
                ..Start::default()
            };
            Machine::new(Kind::Nes, &nes_rom(), &start, 1e12).unwrap()
        };
        let (mut europe, mut usa) = (on("Game (Europe).nes"), on("Game (USA).nes"));
        assert!(europe.core().rate() < 51.0 && usa.core().rate() > 60.0);
        europe.run_frame(1e12);
        assert_eq!(europe.size(), (256, 224));
        assert_eq!(europe.frame().len(), 4 * 256 * 224);
        // (The battery's, as the header says.)
        europe.load_save(0, &[5; 0x2000]).unwrap();
        // Another member's file has another name.
        usa.load_state(&europe.save_state()).unwrap();
        assert!(usa.core().rate() < 51.0);
        assert_eq!(usa.checksum(), europe.checksum());
        assert!(usa.load_state(b"none").is_err());
    }

    /// A loop, on the Super Nintendo, in a cartridge with memory.
    fn snes_rom() -> Vec<u8> {
        let mut rom = vec![0; 0x8000];
        rom[..4].copy_from_slice(&[0x78, 0x18, 0x80, 0xFE]);
        rom[0x7FC0..0x7FD5].fill(b' ');
        rom[0x7FD5..0x7FDA].copy_from_slice(&[0x20, 2, 5, 3, 2]);
        rom[0x7FDC..0x7FE0].copy_from_slice(&[0xFF, 0xFF, 0, 0]);
        rom[0x7FFC..0x7FFE].copy_from_slice(&[0x00, 0x80]);
        rom
    }

    #[test]
    fn a_super_nintendo_of_the_games_region() {
        let on = |name: &str| {
            let start = Start {
                name: name.to_owned(),
                ..Start::default()
            };
            Machine::new(Kind::Snes, &snes_rom(), &start, 1e12).unwrap()
        };
        // (The header says Europe.)
        let (mut europe, mut usa) = (on("Game.sfc"), on("Game (USA).sfc"));
        assert!(europe.core().rate() < 51.0 && usa.core().rate() > 60.0);
        europe.run_frame(1e12);
        assert_eq!(europe.size(), (256, 224));
        assert_eq!(europe.frame().len(), 4 * 256 * 224);
        europe.load_save(0, &[5; 0x2000]).unwrap();
        // Another member's file has another name.
        usa.load_state(&europe.save_state()).unwrap();
        assert!(usa.core().rate() < 51.0);
        assert_eq!(usa.checksum(), europe.checksum());
        assert!(usa.load_state(b"none").is_err());
    }

    /// A loop, in a cartridge with memory.
    fn gba_rom() -> Vec<u8> {
        let mut rom = vec![0; 0x200];
        rom[..4].copy_from_slice(&0xEAFF_FFFE_u32.to_le_bytes());
        rom[0xB2] = 0x96;
        rom[0x100..0x10A].copy_from_slice(b"SRAM_V113\0");
        rom
    }

    #[test]
    fn one_without_a_cartridge() {
        let new = || {
            let mut m = Machine::new(Kind::Gba, &gba_rom(), &Start::default(), 1e12).unwrap();
            m.prepare(1, Vec::new(), Look::default());
            m
        };
        let (mut a, mut b) = (new(), new());
        a.plug(1, &[]).unwrap();
        a.run_frame(1e12);
        assert!(a.take_save(1, true).is_none());
        b.load_state(&a.save_state()).unwrap();
        assert_eq!(a.checksum(), b.checksum());
        a.unplug(1);
        assert!(!a.is_linked());
        // A Game Boy waits for nobody.
        let mut gb = machine();
        gb.prepare(1, Vec::new(), Look::Greys);
        assert!(gb.plug(1, &[]).is_err() && !gb.is_linked());
    }

    #[test]
    fn two_advances_linked() {
        let new = || Machine::new(Kind::Gba, &gba_rom(), &Start::default(), 1e12).unwrap();
        let (mut a, mut b) = (new(), new());
        a.run_frame(1e12);
        assert_eq!(a.size(), (240, 160));
        a.prepare(1, gba_rom(), Look::default());
        a.plug(1, &[7; 0x8000]).unwrap();
        b.prepare(1, gba_rom(), Look::default());
        b.load_state(&a.save_state()).unwrap();
        for m in [&mut a, &mut b] {
            m.set_together(true);
            m.press(1, pad::L1 | pad::CIRCLE);
            m.run_frame(1e12);
        }
        assert_eq!(a.checksum(), b.checksum());
        assert!(b.core_mut().battery(1, 0).starts_with(&[7; 32]));
    }

    #[test]
    fn four_advances_linked() {
        let new = || Machine::new(Kind::Gba, &gba_rom(), &Start::default(), 1e12).unwrap();
        let saved = |m: &mut Machine, k: usize| m.core_mut().battery(k, 0)[0];
        let (mut a, mut b) = (new(), new());
        a.show(Shown::All);
        for id in 1..=4 {
            a.prepare(id, if id == 2 { Vec::new() } else { gba_rom() }, Look::default());
            b.prepare(id, if id == 2 { Vec::new() } else { gba_rom() }, Look::default());
        }
        for (id, size) in [(1, (480, 160)), (2, (480, 320)), (3, (480, 320))] {
            let save = vec![id as u8; if id == 2 { 0 } else { 0x8000 }];
            a.plug(id, &save).unwrap();
            assert_eq!(a.size(), size);
            assert_eq!(a.frame().len(), 4 * size.0 * size.1);
        }
        assert!(a.plug(4, &[]).is_err() && a.plug(3, &[]).is_err());
        a.run_frame(1e12);
        b.load_state(&a.save_state()).unwrap();
        assert_eq!(b.linked(), [1, 2, 3]);
        assert_eq!((saved(&mut b, 1), saved(&mut b, 3)), (1, 3));
        // The first of them goes, and another comes: the rest move up.
        a.unplug(1);
        b.forget(1);
        let without = a.save_state();
        a.plug(4, &[4; 0x8000]).unwrap();
        for state in [without, a.save_state()] {
            b.load_state(&state).unwrap();
        }
        assert_eq!(b.linked(), [2, 3, 4]);
        assert_eq!((saved(&mut b, 2), saved(&mut b, 3)), (3, 4));
        for m in [&mut a, &mut b] {
            m.set_together(true);
            m.press(3, pad::CIRCLE);
            m.run_frame(1e12);
        }
        assert_eq!(a.checksum(), b.checksum());
        // One it does not know: as it was.
        a.prepare(9, gba_rom(), Look::default());
        a.unplug(3);
        a.plug(9, &[]).unwrap();
        let was = b.save_state();
        assert!(b.load_state(&a.save_state()).is_err());
        assert!(b.save_state() == was);
    }

    #[test]
    fn rooms_go_back() {
        let mut m = machine();
        m.set_together(true);
        m.run_frame(0.0);
        m.keep(3);
        let then = m.checksum();
        assert_eq!(m.kept_checksum(3), Some(then));
        m.press(0, pad::START);
        m.run_frame(0.0);
        assert_ne!(m.checksum(), then);
        m.back_to(3).unwrap();
        assert_eq!(m.checksum(), then);
        assert!(m.back_to(0).is_err());
    }

    #[test]
    fn codes_refused() {
        let mut m = machine();
        let refused = m.set_codes("\tLives\n010238CD\n\n\tBad\nhello");
        assert_eq!(refused.len(), 1);
        assert_eq!(refused[0].0, "Bad");
    }

    #[test]
    fn saves_are_checked() {
        assert!(check_save(Kind::Gb, &clock_rom(), &[0; 0x2000]).is_ok());
        assert!(check_save(Kind::Gb, &clock_rom(), &[0; 77]).is_err());
    }
}
