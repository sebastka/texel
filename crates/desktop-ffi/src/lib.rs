//! The desktop application for interfaces written in other languages
//! (`include/texel.h`): requests and answers in JSON, events by a callback,
//! and the window a game is shown in.

mod keys;

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::num::{NonZeroU32, NonZeroUsize};
use std::path::PathBuf;
use std::ptr::NonNull;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};

use raw_window_handle::{
    RawDisplayHandle, RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle, XcbDisplayHandle, XcbWindowHandle,
};
use serde::Deserialize;
use serde_json::{Value, json};
use texel_desktop::player::netplay::Half;
use texel_desktop::player::pads::{self, Heard};
use texel_desktop::player::{self, Heap, Window};
use texel_desktop::{App, Console, Entry, GameSettings, Options, Places, Playing, Settings};

/// The consoles live where their compiled code can reach them.
#[global_allocator]
static HEAP: Heap = Heap;

/// The application, for its interface.
pub struct Texel {
    app: Arc<App>,
    playing: Mutex<Option<Playing>>,
    window: Mutex<Option<(Window, (u32, u32))>>,
    keys: Mutex<keys::Keys>,
    tell: Teller,
}

/// The interface's callback.
#[derive(Clone)]
struct Teller {
    /// False once the interface has gone: work still ending says nothing.
    open: Arc<RwLock<bool>>,
    event: extern "C" fn(*mut c_void, *const c_char),
    context: usize,
}

impl Teller {
    fn tell(&self, v: &Value) {
        let open = self.open.read().unwrap_or_else(PoisonError::into_inner);
        if !*open {
            return;
        }
        if let Ok(text) = CString::new(v.to_string()) {
            (self.event)(self.context as *mut c_void, text.as_ptr());
        }
    }
}

/// What the interface asks, as JSON: `{"call": "games"}`,
/// `{"call": "play", "id": "...", "state": 2}`...
#[derive(Debug, Deserialize)]
#[serde(tag = "call", rename_all = "camelCase", rename_all_fields = "camelCase")]
enum Request {
    Settings,
    /// Some settings, as `Settings` has them: the others stay.
    Change {
        settings: serde_json::Map<String, Value>,
    },
    Rescan,
    /// The consoles played.
    Consoles,
    Games,
    Game {
        id: String,
    },
    /// A game as the list has it (`Game` is for its page).
    Entry {
        id: String,
    },
    Cover {
        id: String,
    },
    /// Its title screen, and a picture of it: "shot" tells. Its description
    /// too, when it is not known: "game" tells.
    Shots {
        id: String,
    },
    /// All that is known about it: its description, its files...
    About {
        id: String,
    },
    /// Checks these games' images against Redump; none given: all that are
    /// not checked yet.
    CheckDumps {
        #[serde(default)]
        ids: Vec<String>,
    },
    StopChecks,
    Bioses,
    Firmware,
    /// A game's own settings: all of them.
    ChangeGame {
        id: String,
        settings: GameSettings,
    },
    Codes {
        id: String,
    },
    DeleteState {
        id: String,
        slot: u8,
    },

    /// Reads a game's zipped disc once, as playing needs: true if that is
    /// to be waited for ("prepared" tells).
    Prepare {
        id: String,
    },
    /// The room this is in (none: null).
    Room,
    OpenRoom,
    JoinRoom {
        code: String,
    },
    LeaveRoom,
    /// Follows the room's host into the game it started.
    PlayRoom,
    Say {
        text: String,
    },
    /// Host: who holds the controllers.
    Ports {
        ports: [Vec<u8>; 4],
    },
    /// Host: the screen is split, controller 1's half; or not.
    View {
        view: Option<Half>,
    },
    RoomSettings {
        rollback: Option<bool>,
        datagrams: Option<bool>,
        direct: Option<bool>,
    },

    /// The game has the controllers from now on, or the menus have
    /// ("pad" tells what is done with them).
    InGame {
        on: bool,
    },

    /// The server's states of a game.
    ServerStates {
        id: String,
    },
    /// Another version of a cartridge, to open its page.
    Version {
        id: String,
    },
    /// Everything saved in cartridges.
    CartridgeSaves,
    /// When a game last saved in its cartridge.
    Saved {
        id: String,
    },
    ImportCartridge {
        id: String,
        file: PathBuf,
    },
    ExportCartridge {
        id: String,
        file: PathBuf,
    },
    DeleteCartridge {
        id: String,
    },
    /// The cards a console's games can be played with.
    CardChoices {
        console: Console,
    },

    Server,
    /// Signs in to a server: the page to open.
    Connect {
        url: String,
    },
    Disconnect,

    Cards {
        console: Console,
    },
    NewCard {
        console: Console,
        name: String,
        /// On the server.
        #[serde(default)]
        server: bool,
    },
    RenameCard {
        console: Console,
        name: String,
        new: String,
    },
    DeleteCard {
        console: Console,
        name: String,
    },
    ImportCard {
        console: Console,
        file: PathBuf,
    },
    ExportCard {
        console: Console,
        name: String,
        file: PathBuf,
    },
    DeleteSave {
        console: Console,
        name: String,
        save: String,
    },
    CopySave {
        console: Console,
        name: String,
        save: String,
        to: String,
        /// Then deletes it where it was.
        #[serde(default)]
        away: bool,
    },
    ReplaceCard {
        console: Console,
        name: String,
        file: PathBuf,
    },

    Controllers,
    /// The player who has the keyboard and the mouse: 0 or 1.
    Keyboard,
    /// Gives a controller (none: the keyboard and the mouse) to a player.
    Give {
        id: Option<u32>,
        port: usize,
    },
    /// A control held now on a kind of controller, and its name.
    Pressed {
        kind: String,
    },

    Play {
        id: String,
        state: Option<u8>,
    },
    /// A console without a disc, with this BIOS.
    Console {
        bios: String,
    },
    /// The memory cards a console without a disc is started with; given
    /// some: from now on.
    ConsoleCards {
        console: Console,
        cards: Option<[String; 2]>,
    },
    /// Downloads a game of the server's, or goes on.
    Download {
        id: String,
    },
    StopDownload {
        id: String,
    },
    /// Removes a downloaded game from this computer.
    RemoveDownload {
        id: String,
    },
    Downloads,
    /// What went wrong, for the server's administrator.
    Report {
        text: String,
    },
    Stop,
    Pause {
        on: bool,
    },
    Fast {
        on: bool,
    },
    Reset,
    Analog {
        port: usize,
    },
    SaveState {
        slot: u8,
    },
    LoadState {
        slot: u8,
    },
    /// The cartridges a second console can have, for a game, whose titles
    /// have these words.
    Linkable {
        id: String,
        #[serde(default)]
        search: String,
    },
    /// One more console with this cartridge (empty: none), linked to those
    /// that run: answers its id ("linked" tells when; in a room, the room).
    Link {
        id: String,
    },
    /// Takes a linked console away.
    Unlink {
        console: u32,
    },
    /// How many play here.
    Players,
    /// The sun on the cartridge's sensor, 0 to 255.
    Light {
        level: u8,
    },
    /// Cards for the e-Reader, from this file or picture (a `.pgm`):
    /// "dotCodes" tells.
    DotCodes {
        file: PathBuf,
        name: String,
    },
    /// Wireless adapters link the consoles, or the cable.
    Wireless {
        on: bool,
    },
    /// The light gun is plugged in, which `texel_aim` aims; or not.
    Gun {
        on: bool,
    },
    /// What is plugged in a controller's place: "mouse", "scope",
    /// "justifier", else nothing.
    Point {
        pointer: String,
    },
    /// What is plugged in a controller: "memory", "rumble" or "none".
    Pak {
        port: usize,
        pak: String,
    },
    Disc {
        id: String,
    },
    /// A code on, with its value; or off (no value).
    Code {
        id: String,
        value: Option<u32>,
    },
    CodesOn,
    /// The picture now, to this file (PNG).
    Picture {
        file: PathBuf,
    },
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

type Answer = Result<Value, String>;
type Events = Box<dyn Fn(player::Event) + Send + Sync>;

fn to_json_opt(v: Option<impl serde::Serialize>) -> Answer {
    serde_json::to_value(v).map_err(|e| e.to_string())
}

fn done(r: Result<(), impl std::fmt::Display>) -> Answer {
    // (With what caused it, when that is known.)
    r.map(|()| Value::Null).map_err(|e| format!("{e:#}"))
}

impl Texel {
    fn answer(&self, r: Request) -> Answer {
        let app = &self.app;
        let to_json = |v| serde_json::to_value(v).map_err(|e: serde_json::Error| e.to_string());
        match r {
            Request::Settings => to_json(app.settings()),
            Request::Change { settings } => {
                let mut all = serde_json::to_value(app.settings()).map_err(|e| e.to_string())?;
                if let Some(all) = all.as_object_mut() {
                    all.extend(settings);
                }
                let new: Settings = serde_json::from_value(all).map_err(|e| e.to_string())?;
                app.change(|s| *s = new);
                self.refresh();
                Ok(Value::Null)
            }
            Request::Rescan => {
                app.rescan();
                Ok(Value::Null)
            }
            Request::Consoles => serde_json::to_value(texel_desktop::consoles()).map_err(|e| e.to_string()),
            Request::Games => serde_json::to_value(app.games()).map_err(|e| e.to_string()),
            Request::Game { id } => {
                let e = app.game(&id).ok_or("the game is no longer in the library")?;
                app.look_up_cards(&e);
                let own = app.settings().own.get(&e.key).cloned().unwrap_or_default();
                Ok(json!({
                    "game": e,
                    "settings": own,
                    "bios": app.bios_of(&id),
                    "advanceBios": e.console == texel_desktop::Platform::Gba && app.has_advance_bios(),
                    "cards": app.cards_of(&e),
                    "states": app.states(&e.key),
                    "directory": app.directory(&id),
                    "download": app.download_of(&id),
                }))
            }
            Request::Entry { id } => to_json_opt(app.game(&id)),
            Request::Cover { id } => {
                app.cover(&id);
                Ok(Value::Null)
            }
            Request::Shots { id } => {
                app.shots(&id);
                app.look_up(&id);
                Ok(Value::Null)
            }
            Request::About { id } => app
                .about(&id)
                .map_err(|e| format!("{e:#}"))
                .and_then(|a| serde_json::to_value(a).map_err(|e| e.to_string())),
            Request::CheckDumps { ids } => {
                app.check_dumps(&ids);
                Ok(Value::Null)
            }
            Request::StopChecks => {
                app.stop_checks();
                Ok(Value::Null)
            }
            Request::Firmware => serde_json::to_value(app.firmware()).map_err(|e| e.to_string()),
            Request::Bioses => serde_json::to_value(app.bioses()).map_err(|e| e.to_string()),
            Request::ChangeGame { id, settings } => {
                let e = app.game(&id).ok_or("the game is no longer in the library")?;
                app.change(|s| {
                    s.own.insert(e.key, settings);
                });
                self.refresh();
                Ok(Value::Null)
            }
            Request::Codes { id } => serde_json::to_value(app.codes(&id)).map_err(|e| e.to_string()),
            Request::DeleteState { id, slot } => done(app.delete_state(&id, slot)),
            Request::Prepare { id } => app.prepare(&id).map(Value::Bool).map_err(|e| format!("{e:#}")),
            Request::Room => to_json_opt(app.room_status()),
            Request::OpenRoom => done(app.open_room()),
            Request::JoinRoom { code } => done(app.join_room(&code)),
            Request::LeaveRoom => {
                app.leave_room();
                Ok(Value::Null)
            }
            Request::PlayRoom => self.run(|app, events| app.play_room(events)),
            Request::Say { text } => {
                app.say(&text);
                Ok(Value::Null)
            }
            Request::Ports { ports } => {
                app.set_ports(ports);
                Ok(Value::Null)
            }
            Request::View { view } => {
                app.set_view(view);
                Ok(Value::Null)
            }
            Request::RoomSettings {
                rollback,
                datagrams,
                direct,
            } => {
                app.set_room_settings(rollback, datagrams, direct);
                Ok(Value::Null)
            }
            Request::InGame { on } => {
                pads::in_game(on);
                Ok(Value::Null)
            }

            Request::ServerStates { id } => app
                .server_states(&id)
                .map_err(|e| format!("{e:#}"))
                .and_then(|s| serde_json::to_value(s).map_err(|e| e.to_string())),
            Request::Version { id } => done(app.version(&id)),
            Request::CartridgeSaves => app
                .cartridge_saves()
                .map_err(|e| format!("{e:#}"))
                .and_then(|s| serde_json::to_value(s).map_err(|e| e.to_string())),
            Request::Saved { id } => app
                .saved(&id)
                .map_err(|e| format!("{e:#}"))
                .and_then(|s| serde_json::to_value(s).map_err(|e| e.to_string())),
            Request::ImportCartridge { id, file } => done(app.import_save(&id, &file)),
            Request::ExportCartridge { id, file } => done(app.export_save(&id, &file)),
            Request::DeleteCartridge { id } => done(app.delete_cartridge_save(&id)),
            Request::CardChoices { console } => Ok(app
                .card_choices(console)
                .into_iter()
                .map(|(id, name)| json!({"id": id, "name": name}))
                .collect()),

            Request::Server => serde_json::to_value(app.server()).map_err(|e| e.to_string()),
            Request::Connect { url } => app.connect(&url).map(Value::from).map_err(|e| format!("{e:#}")),
            Request::Disconnect => {
                app.disconnect();
                Ok(Value::Null)
            }

            Request::Cards { console } => serde_json::to_value(app.cards(console)).map_err(|e| e.to_string()),
            Request::NewCard { console, name, server } => done(if server {
                app.new_server_card(console, &name)
            } else {
                app.new_card(console, &name)
            }),
            Request::RenameCard { console, name, new } => {
                self.unused(console, &name)?;
                done(app.rename_card(console, &name, &new))
            }
            Request::DeleteCard { console, name } => {
                self.unused(console, &name)?;
                done(app.delete_card(console, &name))
            }
            Request::ImportCard { console, file } => app
                .import_card(console, &file)
                .map(Value::from)
                .map_err(|e| format!("{e:#}")),
            Request::ExportCard { console, name, file } => done(app.export_card(console, &name, &file)),
            Request::DeleteSave { console, name, save } => {
                self.unused(console, &name)?;
                done(app.delete_save(console, &name, &save))
            }
            Request::CopySave {
                console,
                name,
                save,
                to,
                away,
            } => {
                self.unused(console, &to)?;
                if away {
                    self.unused(console, &name)?;
                }
                done(app.copy_save(console, &name, &save, &to, away))
            }
            Request::ReplaceCard { console, name, file } => {
                self.unused(console, &name)?;
                done(app.replace_card(console, &name, &file))
            }

            Request::Controllers => Ok(pads::plugged()
                .into_iter()
                .map(|c| {
                    let map = app.settings().mappings.get(&c.kind).cloned();
                    let map = map.unwrap_or_else(|| pads::usual().to_vec());
                    json!({
                        "id": c.id,
                        "kind": c.kind,
                        "name": c.name,
                        "port": c.port,
                        "buttons": pads::BUTTONS.iter().zip(&map).map(|(b, &c)| json!({
                            "button": b,
                            "control": c,
                            "name": pads::name(c),
                        })).collect::<Vec<_>>(),
                    })
                })
                .collect()),
            Request::Keyboard => Ok(json!(pads::keyboard())),
            Request::Give { id, port } => {
                match id {
                    Some(id) => pads::give(id, port),
                    None => pads::give_keyboard(port),
                }
                Ok(Value::Null)
            }
            Request::Pressed { kind } => Ok(match pads::pressed(&kind) {
                Some(c) => json!({"control": c, "name": pads::name(c)}),
                None => Value::Null,
            }),

            Request::Play { id, state } => self.run(|app, events| app.play(&id, Options { state }, events)),
            Request::Console { bios } => self.run(|app, events| app.start_console(&bios, events)),
            Request::ConsoleCards { console, cards } => {
                let e = Entry::console(console);
                if let Some(cards) = cards {
                    app.change(|s| s.own.entry(e.key.clone()).or_default().cards = Some(cards));
                }
                Ok(json!(app.cards_of(&e)))
            }
            Request::Download { id } => done(app.download(&id)),
            Request::StopDownload { id } => done(app.stop_download(&id)),
            Request::RemoveDownload { id } => done(app.remove_download(&id)),
            Request::Downloads => serde_json::to_value(app.downloads()).map_err(|e| e.to_string()),
            Request::Report { text } => done(app.report(&text)),
            Request::Stop => {
                let playing = lock(&self.playing).take();
                drop(playing);
                lock(&self.keys).clear();
                Ok(Value::Null)
            }
            Request::Pause { on } => self.with(|p| p.player.pause(on)),
            Request::Fast { on } => self.with(|p| p.player.fast(on)),
            Request::Reset => self.with(|p| p.player.reset()),
            Request::Analog { port } => self.with(|p| p.player.press_analog(port)),
            Request::SaveState { slot } => {
                let tell = self.tell.clone();
                self.with(|p| {
                    p.save_state(slot, move |r| {
                        tell.tell(&json!({"event": "stateSaved", "slot": slot, "error": r.err()}));
                    });
                })
            }
            Request::LoadState { slot } => {
                let tell = self.tell.clone();
                self.with(|p| {
                    p.load_state(slot, move |r| {
                        tell.tell(&json!({"event": "stateLoaded", "slot": slot, "error": r.err()}));
                    });
                })
            }
            Request::Linkable { id, search } => {
                serde_json::to_value(app.linkable(&id, &search)).map_err(|e| e.to_string())
            }
            Request::Link { id } => match &*lock(&self.playing) {
                Some(p) => p.link(&id).map(|n| json!(n)).map_err(|e| format!("{e:#}")),
                None => Err("no game is running".into()),
            },
            Request::Unlink { console } => self.with(|p| p.unlink(console)),
            Request::Players => Ok(json!(pads::players())),
            Request::Light { level } => self.with(|p| p.player.light(level)),
            Request::DotCodes { file, name } => {
                let data = std::fs::read(&file).map_err(|e| e.to_string())?;
                let tell = self.tell.clone();
                self.with(|p| {
                    p.player.cards(data, move |r| {
                        tell.tell(&json!({"event": "dotCodes", "name": name, "error": r.err()}));
                    });
                })
            }
            Request::Wireless { on } => self.with(|p| p.player.wireless(on)),
            Request::Gun { on } => self.with(|p| p.player.aim(on.then(player::Aim::default))),
            Request::Pak { port, pak } => self.with(|p| p.player.pak(port, &pak)),
            Request::Point { pointer } => self.with(|p| p.player.point_with(player::Pointer::from_name(&pointer))),
            Request::Disc { id } => {
                let tell = self.tell.clone();
                self.with(|p| {
                    p.change_disc(&id, move |r| {
                        tell.tell(&json!({"event": "discChanged", "error": r.err()}));
                    });
                })
            }
            Request::Code { id, value } => self.with(|p| p.code(&id, value)),
            Request::CodesOn => {
                let playing = lock(&self.playing);
                Ok(json!(playing.as_ref().map(Playing::codes_on).unwrap_or_default()))
            }
            Request::Picture { file } => {
                let tell = self.tell.clone();
                self.with(|p| {
                    p.player.picture(move |r| {
                        let r = r.and_then(|png| std::fs::write(&file, png).map_err(|e| e.to_string()));
                        tell.tell(&json!({"event": "picture", "file": file, "error": r.err()}));
                    });
                })
            }
        }
    }

    /// Does something with the game being played, if any.
    fn with(&self, f: impl FnOnce(&Playing)) -> Answer {
        match &*lock(&self.playing) {
            Some(p) => {
                f(p);
                Ok(Value::Null)
            }
            None => Err("no game is running".into()),
        }
    }

    /// The running game's settings, as they are now.
    fn refresh(&self) {
        if let Some(p) = &*lock(&self.playing) {
            p.refresh();
        }
    }

    /// A card in the console's slot is the game's: not changed under it.
    fn unused(&self, console: Console, name: &str) -> Result<(), String> {
        match &*lock(&self.playing) {
            Some(p) if p.entry.console == console && p.cards.iter().any(|c| c == name) => {
                Err(format!("{} is being played with that card", p.entry.title))
            }
            _ => Ok(()),
        }
    }

    fn run(&self, start: impl FnOnce(&Arc<App>, Events) -> anyhow::Result<Playing>) -> Answer {
        let mut playing = lock(&self.playing);
        // The one before stops first, its cards saved.
        *playing = None;
        lock(&self.keys).clear();
        let tell = self.tell.clone();
        let events: Events = Box::new(move |e| {
            tell.tell(&match e {
                player::Event::Started { renderer, senses } => {
                    json!({"event": "started", "renderer": renderer, "senses": senses_of(senses)})
                }
                player::Event::Ratio(ratio) => json!({"event": "ratio", "ratio": ratio}),
                player::Event::Linked {
                    ids,
                    wireless,
                    cards,
                    error,
                } => {
                    json!({"event": "linked", "consoles": ids, "wireless": wireless, "cards": cards, "error": error})
                }
                player::Event::Speed { fps, full, size } => {
                    json!({"event": "speed", "fps": fps, "full": full, "width": size.0, "height": size.1})
                }
                player::Event::CodesRefused(list) => json!({"event": "codesRefused", "codes": list}),
                player::Event::Failed(why) => json!({"event": "failed", "error": why}),
                // (The application's.)
                player::Event::Card { .. } | player::Event::Cartridge { .. } | player::Event::Room(_) => return,
            });
        });
        let p = start(&self.app, events).map_err(|e| format!("{e:#}"))?;
        if let Some((w, size)) = *lock(&self.window) {
            p.player.show(w, size);
        }
        // (A room's may not be in the library here.)
        let listed = self.app.game(&p.entry.id).is_some();
        lock(&self.keys).begin(p.entry.console.key() == "n64");
        let answer = json!({"id": p.entry.id, "listed": listed});
        *playing = Some(p);
        Ok(answer)
    }
}

/// What a cartridge and its console have, by the names the web app uses.
fn senses_of(s: player::Senses) -> Vec<&'static str> {
    // (Of a console whose controllers take paks, only Game Boy cartridges.)
    let links = if s.pak.is_none() || s.transfer { s.links } else { 0 };
    let all = [
        (s.tilt, "tilt"),
        (s.gyro, "gyro"),
        (s.light, "light"),
        (s.wireless, "wireless"),
        (s.cards, "cards"),
        (s.zapper, "zapper"),
        (s.bare, "bare"),
        (links > 0, "link"),
        (links > 1, "four"),
        (s.transfer, "transfer"),
        (s.pak == Some("memory"), "pak-memory"),
        (s.pak == Some("rumble"), "pak-rumble"),
        (s.pak == Some("none"), "pak-none"),
        (s.pointers, "pointers"),
        (s.four, "pads"),
        (s.made_for == Some(player::Pointer::Mouse), "for-mouse"),
        (s.made_for == Some(player::Pointer::SuperScope), "for-scope"),
        (s.made_for == Some(player::Pointer::Justifier), "for-justifier"),
    ];
    all.into_iter().filter_map(|(has, name)| has.then_some(name)).collect()
}

/// A string of the caller's; empty when it is none.
///
/// # Safety
///
/// `s` is null or a string.
#[allow(unsafe_code)]
unsafe fn text<'a>(s: *const c_char) -> std::borrow::Cow<'a, str> {
    if s.is_null() {
        return "".into();
    }
    // SAFETY: the caller's.
    unsafe { CStr::from_ptr(s) }.to_string_lossy()
}

fn give(s: String) -> *mut c_char {
    // (JSON has no zero byte.)
    CString::new(s).unwrap_or_default().into_raw()
}

/// See `texel.h`.
///
/// # Safety
///
/// `event` can be called from any thread with `context` until
/// `texel_close`; `error` is null or writable.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn texel_open(
    event: extern "C" fn(*mut c_void, *const c_char),
    context: *mut c_void,
    error: *mut *mut c_char,
) -> *mut Texel {
    let filter = tracing_subscriber::EnvFilter::try_from_env("TEXEL_LOG")
        .unwrap_or_else(|_| "info,wgpu_core=warn,wgpu_hal=warn,naga=warn".into());
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init();
    let tell = Teller {
        open: Arc::new(RwLock::new(true)),
        event,
        context: context as usize,
    };
    let events = tell.clone();
    let app = Places::usual().and_then(|places| {
        App::new(places, move |e| {
            if let Ok(v) = serde_json::to_value(e) {
                events.tell(&v);
            }
        })
    });
    match app {
        Ok(app) => {
            let moves = tell.clone();
            pads::listen(move |h| {
                moves.tell(&match h {
                    Heard::Move(m) => json!({"event": "pad", "move": format!("{m:?}").to_lowercase()}),
                    Heard::Came(name, port) => json!({"event": "controller", "here": true, "name": name, "port": port}),
                    Heard::Left(name, port) => {
                        json!({"event": "controller", "here": false, "name": name, "port": port})
                    }
                });
            });
            Box::into_raw(Box::new(Texel {
                app,
                playing: Mutex::default(),
                window: Mutex::default(),
                keys: Mutex::default(),
                tell,
            }))
        }
        Err(e) => {
            if !error.is_null() {
                // SAFETY: the caller's.
                unsafe { *error = give(format!("{e:#}")) };
            }
            std::ptr::null_mut()
        }
    }
}

/// See `texel.h`.
///
/// # Safety
///
/// `texel` is `texel_open`'s, not used after.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn texel_close(texel: *mut Texel) {
    if !texel.is_null() {
        // SAFETY: the caller's.
        let texel = unsafe { Box::from_raw(texel) };
        let tell = texel.tell.clone();
        pads::deaf();
        drop(texel);
        *tell.open.write().unwrap_or_else(PoisonError::into_inner) = false;
    }
}

/// See `texel.h`.
///
/// # Safety
///
/// `texel` is `texel_open`'s, `request` a string.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn texel_call(texel: *const Texel, request: *const c_char) -> *mut c_char {
    // SAFETY: the caller's.
    let (Some(texel), request) = (unsafe { (texel.as_ref(), text(request)) }) else {
        return std::ptr::null_mut();
    };
    let answer = serde_json::from_str(&request)
        .map_err(|e| format!("a bad request: {e}"))
        .and_then(|r| texel.answer(r));
    give(
        match answer {
            Ok(v) => json!({ "ok": v }),
            Err(e) => json!({ "error": e }),
        }
        .to_string(),
    )
}

/// See `texel.h`.
///
/// # Safety
///
/// `s` is null or a string given here, not used after.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn texel_free(s: *mut c_char) {
    if !s.is_null() {
        // SAFETY: the caller's.
        drop(unsafe { CString::from_raw(s) });
    }
}

/// See `texel.h`.
///
/// # Safety
///
/// `texel` is `texel_open`'s; the window and its display stay until
/// `texel_hide` or `texel_close` returns.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn texel_show(
    texel: *const Texel,
    system: c_int,
    display: *mut c_void,
    window: usize,
    width: u32,
    height: u32,
) {
    // SAFETY: the caller's.
    let Some(texel) = (unsafe { texel.as_ref() }) else {
        return;
    };
    let handles: Option<(RawDisplayHandle, RawWindowHandle)> = match system {
        0 => NonNull::new(display)
            .zip(NonZeroUsize::new(window).and_then(|w| NonNull::new(w.get() as *mut c_void)))
            .map(|(d, w)| (WaylandDisplayHandle::new(d).into(), WaylandWindowHandle::new(w).into())),
        1 => u32::try_from(window).ok().and_then(NonZeroU32::new).map(|w| {
            (
                XcbDisplayHandle::new(NonNull::new(display), 0).into(),
                XcbWindowHandle::new(w).into(),
            )
        }),
        _ => None,
    };
    let Some((d, w)) = handles else {
        tracing::error!(system, "an unknown window");
        return;
    };
    // SAFETY: the caller's.
    let w = unsafe { Window::new(d, w) };
    let size = (width, height);
    *lock(&texel.window) = Some((w, size));
    if let Some(p) = &*lock(&texel.playing) {
        p.player.show(w, size);
    }
}

/// See `texel.h`.
///
/// # Safety
///
/// `texel` is `texel_open`'s.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn texel_resize(texel: *const Texel, width: u32, height: u32) {
    // SAFETY: the caller's.
    let Some(texel) = (unsafe { texel.as_ref() }) else {
        return;
    };
    if let Some((_, size)) = &mut *lock(&texel.window) {
        *size = (width, height);
    }
    if let Some(p) = &*lock(&texel.playing) {
        p.player.resize((width, height));
    }
}

/// See `texel.h`.
///
/// # Safety
///
/// `texel` is `texel_open`'s.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn texel_hide(texel: *const Texel) {
    // SAFETY: the caller's.
    let Some(texel) = (unsafe { texel.as_ref() }) else {
        return;
    };
    *lock(&texel.window) = None;
    if let Some(p) = &*lock(&texel.playing) {
        p.player.hide();
    }
}

/// See `texel.h`.
///
/// # Safety
///
/// `texel` is `texel_open`'s.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn texel_key(texel: *const Texel, code: u32, pressed: bool) -> bool {
    // SAFETY: the caller's.
    let Some(texel) = (unsafe { texel.as_ref() }) else {
        return false;
    };
    // (A console may have a mouse of its own.)
    if let Some(k) = [0x110, 0x111].iter().position(|c| *c == code)
        && let Some(p) = &*lock(&texel.playing)
        && p.player.mouse_button(k, pressed)
    {
        return true;
    }
    let mut keys = lock(&texel.keys);
    let taken = keys.key(code, pressed);
    if taken && let Some(p) = &*lock(&texel.playing) {
        p.player.keys(keys.pad());
    }
    taken
}

/// See `texel.h`.
///
/// # Safety
///
/// `texel` is `texel_open`'s.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn texel_keys_up(texel: *const Texel) {
    // SAFETY: the caller's.
    let Some(texel) = (unsafe { texel.as_ref() }) else {
        return;
    };
    lock(&texel.keys).clear();
    if let Some(p) = &*lock(&texel.playing) {
        p.player.keys(pads::Pad::default());
        p.player.mouse_rests();
    }
}

/// See `texel.h`.
///
/// # Safety
///
/// `texel` is `texel_open`'s.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn texel_mouse(texel: *const Texel, dx: f32, dy: f32) {
    // SAFETY: the caller's.
    let Some(texel) = (unsafe { texel.as_ref() }) else {
        return;
    };
    if let Some(p) = &*lock(&texel.playing) {
        p.player.mouse_moved(dx, dy);
    }
}

/// See `texel.h`.
///
/// # Safety
///
/// `texel` is `texel_open`'s.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn texel_aim(texel: *const Texel, x: f32, y: f32, trigger: bool, second: bool) {
    // SAFETY: the caller's.
    let Some(texel) = (unsafe { texel.as_ref() }) else {
        return;
    };
    let window = lock(&texel.window).as_ref().map_or((0, 0), |w| w.1);
    if let Some(p) = &*lock(&texel.playing) {
        p.player.aim(Some(player::Aim {
            at: (x >= 0.0 && y >= 0.0).then_some((x, y)),
            trigger,
            second,
            window,
        }));
    }
}
