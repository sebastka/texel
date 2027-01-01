//! A room of the server's: its connection, its members and chat, and the
//! game it plays, run in step by the player (`texel_player::netplay`).
//! People in browsers and in this application play in the same rooms: the
//! messages are the web app's (see the server's `netplay.rs`).
//!
//! It outlives games: the host starts them from the library, and the others
//! follow (`Event::RoomGame`).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, bail, ensure};
use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use reqwest::{StatusCode, Url, header};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use texel_library::platform::Platform;
use texel_library::scan::Game;
use texel_player::netplay::{Half, In, Member as Seat, Out, Ports, Room as Seats, Stage, Status};
use texel_player::{Activation, Codes, Line};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};

use crate::diagnostics::SUM_EVERY;
use crate::peers::{Hooks, PeerStatus, Peers};
use crate::server::Link;
use crate::{App, Event, lock};

/// Chat lines kept.
const LINES: usize = 200;
/// The largest message: a PlayStation 2's state.
const MAX_MESSAGE: usize = 64 << 20;
/// After each datagram session that failed in a row: how long before the
/// next (then the last of these).
const DATAGRAMS_AFTER: [u64; 5] = [3, 10, 30, 60, 180];
/// One that lasted this long worked: the waits start over.
const DATAGRAMS_LASTED: Duration = Duration::from_secs(30);
const DATAGRAMS_WITHIN: Duration = Duration::from_secs(25);

/// What the room plays, as its messages have it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct RoomGame {
    /// The library's id; a disc of the members' own: its hash.
    pub game: String,
    /// The library's id, or `local:` and the hash of the members' own.
    #[serde(default)]
    pub bios: String,
    #[serde(default)]
    pub codes: Option<CodeSet>,
    /// A disc each member has a copy of, not the library's.
    #[serde(default)]
    pub local: Option<Identity>,
    /// The members' consoles linked to the host's. (Not the host's to say:
    /// `Room::link_console`.)
    #[serde(default, skip_serializing)]
    pub links: Vec<Linked>,
}

/// As `RoomGame::game` and `RoomGame::local`, and who brought it.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub(crate) struct Linked {
    pub id: u32,
    pub by: u8,
    pub game: String,
    #[serde(default)]
    pub local: Option<Identity>,
}

/// The same, for the interface.
#[derive(Clone, Debug, Serialize)]
pub struct LinkedConsole {
    pub id: u32,
    pub by: u8,
    /// None: not known yet.
    pub title: Option<String>,
    /// Without a cartridge.
    pub bare: bool,
}

/// The codes of a room's game: the host's, everyone's.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CodeSet {
    codes: Vec<EnabledCode>,
    overclock: u32,
    ram_mi_b: u32,
    wide: bool,
    #[serde(default)]
    no_gte_widescreen: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct EnabledCode {
    name: String,
    body: String,
    activation: String,
}

impl CodeSet {
    pub fn new(codes: &Codes, wide: bool) -> Self {
        Self {
            codes: codes
                .codes
                .iter()
                .map(|(name, body, a)| EnabledCode {
                    name: name.clone(),
                    body: body.clone(),
                    activation: format!("{a:?}"),
                })
                .collect(),
            overclock: codes.overclock.unwrap_or(100),
            ram_mi_b: codes.ram_mib.unwrap_or(2),
            wide,
            no_gte_widescreen: wide,
        }
    }

    /// For the player, and whether they draw for 16:9.
    pub fn player(&self) -> (Codes, bool) {
        let activation = |a: &str| match a {
            "StartFrame" => Activation::StartFrame,
            "Manual" => Activation::Manual,
            _ => Activation::EndFrame,
        };
        let codes = Codes {
            codes: self
                .codes
                .iter()
                .map(|c| (c.name.clone(), c.body.clone(), activation(&c.activation)))
                .collect(),
            overclock: (self.overclock != 100).then_some(self.overclock),
            ram_mib: (self.ram_mi_b != 2).then_some(self.ram_mi_b),
        };
        (codes, self.wide)
    }
}

/// A disc of the members' own, as they recognise it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Identity {
    pub console: Platform,
    pub title: Option<String>,
    pub serial: Option<String>,
    pub size: u64,
    pub hash: String,
    /// The BIOS's name, when it is the members' own.
    pub bios_name: Option<String>,
}

/// Someone in the room.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Member {
    pub id: u8,
    pub name: String,
    /// Has an account: may take over as the host.
    pub registered: bool,
    /// Round trip to the server, in ms.
    #[serde(skip_deserializing)]
    pub rtt: Option<f64>,
    /// The direct connection to them (None: none, or this member).
    #[serde(skip_deserializing)]
    pub direct: Option<PeerStatus>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Said {
    /// None: a notice (someone joined, left...).
    pub from: Option<u8>,
    pub name: String,
    pub text: String,
    /// Unix milliseconds.
    pub at: u64,
}

/// The ways inputs go besides the server's connection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Way {
    #[default]
    Off,
    Opening,
    On,
    Failed,
}

/// The room, for the interface.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomStatus {
    /// Empty until the server let this member in.
    pub code: String,
    /// Its address, for those who join in a browser.
    pub link: String,
    pub me: u8,
    pub host: u8,
    pub members: Vec<Member>,
    pub ports: Ports,
    pub view: Option<Half>,
    pub rollback: bool,
    /// Too many consoles are linked for it: off until fewer are.
    pub rollback_held: bool,
    pub datagrams: bool,
    pub datagrams_available: bool,
    /// How this member's are.
    pub datagrams_way: Way,
    /// Inputs also go straight to the other members.
    pub direct: bool,
    pub direct_available: bool,
    pub chat: VecDeque<Said>,
    /// What it plays.
    pub title: Option<String>,
    /// A cartridge's game: the members' consoles linked to the host's.
    pub linked: Vec<LinkedConsole>,
    /// How the game goes, once this member runs it.
    pub game: Option<Status>,
}

/// What the connection's task is told.
enum Do {
    Send(Message),
    Leave,
}

#[derive(Default)]
struct Inner {
    status: RoomStatus,
    epoch: u32,
    assigned: bool,
    /// The room has a game, and what it is.
    playing: Option<RoomGame>,
    rtts: VecDeque<f64>,
    /// The running game's session, and the epoch it joined.
    relay: Option<(Line, u32)>,
    /// The linked consoles it was given, or is about to be.
    given: Vec<u32>,
    /// Where the server takes this member's datagrams.
    offer: Option<(u16, String)>,
    /// The STUN and TURN servers it gave.
    ice: Value,
}

/// The room this application is in.
pub(crate) struct Room {
    inner: Mutex<Inner>,
    to: UnboundedSender<Do>,
    /// Left on purpose.
    leaving: AtomicBool,
    datagrams: Mutex<Option<wtransport::Connection>>,
    /// The direct connections, while the room has them on.
    peers: Mutex<Option<Arc<Peers>>>,
    link: Arc<Link>,
    app: std::sync::Weak<App>,
    runtime: tokio::runtime::Handle,
}

/// The host holds the first controller.
fn host_alone(host: u8) -> Ports {
    let mut ports = Ports::default();
    ports[0].push(host);
    ports
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

impl Inner {
    fn is_host(&self) -> bool {
        self.status.me == self.status.host
    }

    fn name(&self, id: u8) -> String {
        let m = self.status.members.iter().find(|m| m.id == id);
        m.map_or_else(|| format!("Player {id}"), |m| m.name.clone())
    }

    fn seats(&self) -> Seats {
        Seats {
            me: self.status.me,
            host: self.status.host,
            epoch: self.epoch,
            members: self
                .status
                .members
                .iter()
                .map(|m| Seat {
                    id: m.id,
                    name: m.name.clone(),
                    rtt: m.rtt,
                })
                .collect(),
            ports: self.status.ports.clone(),
            assigned: self.assigned,
            view: self.status.view,
            rollback: self.status.rollback,
        }
    }

    fn tell_game(&self, msg: In) {
        if let Some((line, _)) = &self.relay {
            line.send(msg);
        }
    }

    fn line(&mut self, said: Said) {
        self.status.chat.push_back(said);
        if self.status.chat.len() > LINES {
            self.status.chat.pop_front();
        }
    }

    fn notice(&mut self, text: String) {
        self.line(Said {
            from: None,
            name: String::new(),
            text,
            at: now_ms(),
        });
    }

    fn links(&self) -> &[Linked] {
        self.playing.as_ref().map_or(&[], |p| &p.links)
    }

    fn show_links(&mut self) {
        let there = self.links().iter().map(|l| {
            let known = self.status.linked.iter().find(|k| k.id == l.id);
            let title = l.local.as_ref().and_then(|l| l.title.clone());
            LinkedConsole {
                id: l.id,
                by: l.by,
                title: title.or_else(|| known.and_then(|k| k.title.clone())),
                bare: l.game.is_empty(),
            }
        });
        self.status.linked = there.collect();
    }

    /// The running game is the room's as it is now.
    fn in_game(&self) -> bool {
        self.relay.as_ref().is_some_and(|r| r.1 == self.epoch)
    }
}

/// What the application does about a message, once the room is let go of.
#[derive(Default)]
struct After {
    /// The host started another game, or stopped it (false).
    game: Option<bool>,
    /// The running game's session starts (again).
    join: bool,
    send: Vec<Value>,
    offer: bool,
    close_datagrams: bool,
    /// The direct connections may be to others, on or off.
    peers: bool,
    /// About one of them, from a member.
    rtc: Option<(u8, Value)>,
    ice: Option<Value>,
    /// Another console is linked, or none.
    link: bool,
    /// The key of what is recorded here.
    recorded: Option<String>,
    end: Option<String>,
}

impl Room {
    fn send(&self, v: &Value) {
        let _ = self.to.send(Do::Send(Message::text(v.to_string())));
    }

    fn record(&self, kind: &'static str, data: Value) {
        if let Some(app) = self.app.upgrade() {
            app.record(kind, data);
        }
    }

    fn changed(&self) {
        if let Some(app) = self.app.upgrade() {
            app.tell(Event::Room);
        }
    }

    pub fn is_host(&self) -> bool {
        lock(&self.inner).is_host()
    }

    pub fn status(&self) -> RoomStatus {
        let mut status = lock(&self.inner).status.clone();
        if let Some(peers) = &*lock(&self.peers) {
            let mut each = peers.status();
            for m in &mut status.members {
                m.direct = each.remove(&m.id);
            }
        }
        status
    }

    /// Opens or closes the direct connections, as the room's setting says,
    /// to who is in it.
    fn sync_peers(self: &Arc<Self>) {
        let (on, me, ice, ids) = {
            let inner = lock(&self.inner);
            let s = &inner.status;
            let ids: Vec<u8> = s.members.iter().map(|m| m.id).collect();
            (s.direct && !s.code.is_empty(), s.me, inner.ice.clone(), ids)
        };
        let mut peers = lock(&self.peers);
        if !on {
            if let Some(p) = peers.take() {
                p.close();
            }
            return;
        }
        let peers = peers.get_or_insert_with(|| {
            let signals = Arc::downgrade(self);
            let (receives, changes, records) = (signals.clone(), signals.clone(), signals.clone());
            let hooks = Hooks {
                signal: Box::new(move |v| {
                    if let Some(r) = signals.upgrade() {
                        r.send(v);
                    }
                }),
                receive: Box::new(move |data| {
                    if let Some(r) = receives.upgrade() {
                        lock(&r.inner).tell_game(In::Binary(data, Instant::now()));
                    }
                }),
                record: Box::new(move |kind, data| {
                    if let Some(r) = records.upgrade() {
                        r.record(kind, data);
                    }
                }),
                changed: Box::new(move || {
                    if let Some(r) = changes.upgrade() {
                        r.changed();
                    }
                }),
            };
            Peers::new(me, &ice, hooks, self.runtime.clone())
        });
        peers.sync(&ids);
    }

    fn close_peers(&self) {
        if let Some(p) = lock(&self.peers).take() {
            p.close();
        }
    }

    /// The game the room plays now.
    pub fn game(&self) -> Option<RoomGame> {
        lock(&self.inner).playing.clone()
    }

    /// The running game is the room's.
    pub fn in_game(&self) -> bool {
        lock(&self.inner).in_game()
    }

    /// The player runs the room's game from now on.
    pub fn attach(self: &Arc<Self>, line: Line) {
        // (The messages from here on are the session's.)
        let mut inner = lock(&self.inner);
        inner.relay = Some((line.clone(), inner.epoch));
        inner.given.clear();
        inner.status.game = None;
        self.join(&inner, &line);
    }

    fn join(self: &Arc<Self>, inner: &Inner, line: &Line) {
        let room = self.clone();
        line.join(inner.seats(), move |o| match o {
            Out::Text(v) => {
                if v["type"] == "resync" {
                    let kind = if v["reason"] == "drift" { "desync" } else { "behind" };
                    room.record(kind, json!({"asked": v["to"]}));
                }
                room.send(&v);
            }
            Out::Binary(b) => {
                let _ = room.to.send(Do::Send(Message::binary(b)));
            }
            Out::Datagram(b) => {
                if let Some(p) = &*lock(&room.peers) {
                    p.send(&b);
                }
                if let Some(c) = &*lock(&room.datagrams) {
                    // Lost, like any, when it cannot go.
                    let _ = c.send_datagram(b);
                }
            }
        });
    }

    /// How the game goes, from its session.
    pub fn heard(&self, status: Status) {
        {
            let mut inner = lock(&self.inner);
            if status.epoch != inner.epoch || !inner.in_game() {
                return;
            }
            if status.stage != Stage::Ended {
                inner.status.ports.clone_from(&status.ports);
                inner.assigned = status.assigned;
            }
            if let Some(app) = self.app.upgrade() {
                let me = inner.status.members.iter().find(|m| m.id == inner.status.me);
                app.record_net(&status, me.and_then(|m| m.rtt));
            }
            inner.status.game = Some(status);
        }
        self.changed();
    }

    /// The running game stops: the host's for everyone, another's only for
    /// itself.
    pub fn detach(&self) {
        let mut inner = lock(&self.inner);
        let joined = inner.in_game();
        inner.relay = None;
        inner.status.game = None;
        if joined {
            self.send(&if inner.is_host() {
                json!({"type": "load", "game": null})
            } else {
                json!({"type": "idle", "epoch": inner.epoch})
            });
        }
    }

    /// Host: everyone plays this.
    pub fn load(&self, game: &RoomGame) {
        let mut v = serde_json::to_value(game).unwrap_or_default();
        v["type"] = "load".into();
        self.send(&v);
    }

    /// This member's console, with its cartridge, linked to the host's
    /// instead of the one it linked; None: none any more.
    pub fn link_console(&self, game: Option<&RoomGame>) {
        self.send(&json!({
            "type": "link",
            "game": game.map(|g| &g.game),
            "local": game.and_then(|g| g.local.as_ref()),
        }));
    }

    /// Takes a linked console away: the host may anyone's, others theirs.
    pub fn unlink_console(&self, id: u32) {
        self.send(&json!({"type": "link", "game": null, "id": id}));
    }

    /// Gives the running game the consoles the room has linked now, each
    /// once its cartridge is here.
    pub fn take_links(self: &Arc<Self>) {
        let (Some(app), mut inner) = (self.app.upgrade(), lock(&self.inner)) else {
            return;
        };
        let Some(line) = inner.relay.as_ref().map(|r| r.0.clone()) else {
            return;
        };
        let there = inner.links().to_vec();
        // (At once: what a member sends the host comes after this.)
        let (stay, gone): (Vec<u32>, Vec<u32>) = inner.given.iter().partition(|id| there.iter().any(|l| l.id == **id));
        gone.iter().for_each(|id| line.unlink(*id));
        let new: Vec<Linked> = there.into_iter().filter(|l| !stay.contains(&l.id)).collect();
        inner.given = stay.into_iter().chain(new.iter().map(|l| l.id)).collect();
        let me = inner.status.me;
        drop(inner);
        gone.into_iter().for_each(|id| app.unplugged(id));
        for l in new {
            let (room, app, line) = (self.clone(), app.clone(), line.clone());
            self.runtime
                .spawn_blocking(move || room.take_link(&app, &line, &l, l.by == me));
        }
    }

    fn take_link(&self, app: &Arc<App>, line: &Line, l: &Linked, mine: bool) {
        let found = if l.game.is_empty() {
            Ok((None, app.bare(l.id)))
        } else {
            app.room_entry(&l.game, l.local.as_ref())
                .and_then(|e| Ok((Some(e.title.clone()), app.second(&e, l.id, mine)?)))
        };
        let mut inner = lock(&self.inner);
        // (Gone meanwhile; or the game is.)
        if !inner.given.contains(&l.id) {
            drop(inner);
            app.unplugged(l.id);
            return;
        }
        match found {
            Ok((title, mut second)) => {
                if let Some(there) = inner.status.linked.iter_mut().find(|k| k.id == l.id) {
                    there.title = title.or(there.title.take());
                }
                (second.by, second.mine) = (l.by, mine);
                line.link(second);
            }
            Err(e) => inner.notice(format!("A console of the room cannot be linked here: {e:#}")),
        }
        drop(inner);
        app.tell(Event::Room);
    }

    /// Host: who holds the controllers.
    pub fn set_ports(&self, ports: Ports) {
        {
            let mut inner = lock(&self.inner);
            if !inner.is_host() {
                return;
            }
            inner.tell_game(In::Ports(ports.clone()));
            inner.status.ports = ports;
            inner.assigned = true;
        }
        self.changed();
    }

    /// Host: the screen is split, or not.
    pub fn set_view(&self, view: Option<Half>) {
        {
            let mut inner = lock(&self.inner);
            if !inner.is_host() {
                return;
            }
            inner.tell_game(In::View(view));
            inner.status.view = view;
        }
        self.send(&json!({"type": "view", "view": view}));
        self.changed();
    }

    /// Host: the room's settings; those not given stay.
    pub fn set_settings(&self, rollback: Option<bool>, datagrams: Option<bool>, direct: Option<bool>) {
        let mut v = json!({"type": "settings"});
        for (k, on) in [("rollback", rollback), ("datagrams", datagrams), ("direct", direct)] {
            if let Some(on) = on {
                v[k] = on.into();
            }
        }
        self.send(&v);
    }

    pub fn say(&self, text: &str) {
        self.send(&json!({"type": "chat", "text": text}));
    }

    pub fn leave(&self) {
        self.leaving.store(true, Ordering::Relaxed);
        let _ = self.to.send(Do::Leave);
    }

    /// A text message of the server's.
    fn text(&self, raw: &str) -> After {
        let mut after = After::default();
        let Ok(msg) = serde_json::from_str::<Value>(raw) else {
            return after;
        };
        let kind = msg["type"].as_str().unwrap_or_default();
        let on = |k: &str| msg[k].as_bool() == Some(true);
        let id = |k: &str| msg[k].as_u64().and_then(|n| u8::try_from(n).ok());
        let from = id("from");
        let game = || -> Option<RoomGame> {
            msg["game"].as_str()?;
            serde_json::from_value(msg.clone())
                .inspect_err(|e| tracing::warn!(error = %e, "a room's game that is not one"))
                .ok()
        };
        let mut inner = lock(&self.inner);
        let me = inner.status.me;
        match kind {
            "welcome" => {
                let code = msg["code"].as_str().unwrap_or_default();
                let s = &mut inner.status;
                s.link = format!("{}/#/join/{code}", self.link.url());
                s.code = code.to_owned();
                s.me = id("you").unwrap_or(0);
                s.host = id("host").unwrap_or(0);
                s.rollback = on("rollback");
                s.rollback_held = on("rollbackHeld");
                s.datagrams = on("datagramsOn");
                s.datagrams_available = on("datagramsAvailable");
                s.direct = on("directOn");
                s.direct_available = on("directAvailable");
                s.members = serde_json::from_value(msg["members"].clone()).unwrap_or_default();
                s.chat = serde_json::from_value(msg["chat"].clone()).unwrap_or_default();
                s.ports = host_alone(s.host);
                inner.epoch = msg["epoch"].as_u64().unwrap_or(0) as u32;
                inner.playing = game();
                inner.show_links();
                if let Some(key) = msg["diagnostics"].as_str() {
                    after.recorded = Some(key.to_owned());
                    inner.notice(
                        "The server's administrator has it record how well games run in rooms: speed, connections \
                         (addresses shortened). Not the chat, nor any login. Kept 14 days."
                            .into(),
                    );
                }
                inner.ice = msg["ice"].clone();
                after.peers = true;
                inner.offer = offer(&msg["datagrams"]);
                after.offer = inner.offer.is_some();
                after.game = Some(inner.playing.is_some()).filter(|p| *p || inner.is_host());
            }
            "chat" => {
                if let Ok(said) = serde_json::from_value(msg) {
                    inner.line(said);
                }
            }
            "pong" => {
                if let Some(t) = msg["t"].as_u64() {
                    let rtt = now_ms().saturating_sub(t) as f64;
                    inner.rtts.push_back(rtt);
                    if inner.rtts.len() > 10 {
                        inner.rtts.pop_front();
                    }
                    let mut sorted: Vec<f64> = inner.rtts.iter().copied().collect();
                    sorted.sort_by(f64::total_cmp);
                    let median = sorted[sorted.len() / 2];
                    if let Some(m) = inner.status.members.iter_mut().find(|m| m.id == me) {
                        m.rtt = Some(median);
                    }
                    inner.tell_game(In::Rtt(rtt));
                }
            }
            "rtt" => {
                if let Some(m) = inner.status.members.iter_mut().find(|m| Some(m.id) == from) {
                    m.rtt = msg["ms"].as_f64();
                }
                inner.tell_game(In::Text(msg));
            }
            "error" => inner.notice(msg["text"].as_str().unwrap_or_default().to_owned()),
            "settings" => {
                let was = inner.epoch;
                let mut said = Vec::new();
                let word = |on: bool| if on { "on" } else { "off" };
                let held = on("rollbackHeld");
                if held != inner.status.rollback_held && on("rollback") != inner.status.rollback {
                    inner.notice(if held {
                        "Three consoles or more are linked: the game waits for every input, without rollback.".into()
                    } else {
                        "Fewer consoles are linked: rollback is on again.".into()
                    });
                } else if on("rollback") != inner.status.rollback {
                    said.push(format!("rollback {}", word(on("rollback"))));
                }
                if on("datagrams") != inner.status.datagrams {
                    said.push(format!("datagrams {}", word(on("datagrams"))));
                }
                if on("direct") != inner.status.direct {
                    said.push(format!("direct connections {}", word(on("direct"))));
                }
                inner.status.direct = on("direct");
                after.peers = true;
                inner.status.rollback = on("rollback");
                inner.status.rollback_held = held;
                inner.status.datagrams = on("datagrams");
                inner.epoch = msg["epoch"].as_u64().map_or(was, |e| e as u32);
                if !said.is_empty() {
                    let host = inner.name(inner.status.host);
                    inner.notice(format!("{host} turned {}.", listed(&said)));
                }
                if !on("datagrams") {
                    inner.offer = None;
                    after.close_datagrams = true;
                }
                // Rollback changed in the game: its session starts again.
                let epoch = inner.epoch;
                if epoch != was
                    && let Some(r) = inner.relay.as_mut().filter(|r| r.1 == was)
                {
                    r.1 = epoch;
                    after.join = true;
                }
            }
            "datagrams" => {
                if inner.offer.is_none() {
                    inner.offer = offer(&msg["session"]);
                    after.offer = inner.offer.is_some();
                }
            }
            "link" => {
                let there = serde_json::from_value(msg["links"].clone()).unwrap_or_default();
                if let Some(p) = &mut inner.playing {
                    p.links = there;
                }
                inner.show_links();
                after.link = true;
            }
            // Setting up a direct connection: not the game's.
            "rtc" => after.rtc = from.map(|f| (f, msg)),
            // A new TURN login, for the next attempts.
            "ice" => {
                inner.ice = msg["ice"].clone();
                after.ice = Some(inner.ice.clone());
            }
            _ => {
                match kind {
                    "joined" => {
                        if let Ok(m) = serde_json::from_value::<Member>(msg.clone()) {
                            if inner.is_host() && inner.status.view.is_some() {
                                after
                                    .send
                                    .push(json!({"type": "view", "to": m.id, "view": inner.status.view}));
                            }
                            inner.notice(format!("{} joined.", m.name));
                            inner.status.members.push(m);
                            after.peers = true;
                        }
                    }
                    "left" => {
                        if let Some(i) = id("id") {
                            let name = inner.name(i);
                            inner.notice(format!("{name} left."));
                            inner.status.members.retain(|m| m.id != i);
                            after.peers = true;
                            if inner.status.ports.iter().any(|ids| ids.contains(&i)) {
                                for ids in &mut inner.status.ports {
                                    ids.retain(|x| *x != i);
                                }
                                // Freed, not kept free by the host: for who
                                // comes next.
                                inner.assigned = false;
                            }
                        }
                    }
                    "host" => {
                        let running = inner.in_game()
                            && inner
                                .status
                                .game
                                .as_ref()
                                .is_some_and(|g| matches!(g.stage, Stage::Playing | Stage::Stalled));
                        inner.status.host = id("id").unwrap_or(inner.status.host);
                        inner.epoch = msg["epoch"].as_u64().unwrap_or(0) as u32;
                        if inner.is_host() && inner.status.ports.iter().all(Vec::is_empty) {
                            inner.status.ports[0] = vec![inner.status.me];
                        }
                        let epoch = inner.epoch;
                        if running {
                            if let Some(r) = &mut inner.relay {
                                r.1 = epoch;
                            }
                        } else if inner.is_host() && inner.playing.is_some() {
                            // Not in the game it takes over: it stops.
                            after.send.push(json!({"type": "load", "game": null}));
                        }
                        let text = if inner.is_host() {
                            "You are now the host.".into()
                        } else {
                            format!("{} is now the host.", inner.name(inner.status.host))
                        };
                        inner.notice(text);
                    }
                    "game" => {
                        inner.epoch = msg["epoch"].as_u64().unwrap_or(0) as u32;
                        inner.playing = game();
                        // (Servers before D321 do not say.)
                        if let Some(rollback) = msg["rollback"].as_bool() {
                            inner.status.rollback = rollback;
                            inner.status.rollback_held = on("rollbackHeld");
                        }
                        inner.status.title = None;
                        inner.show_links();
                        after.game = Some(inner.playing.is_some());
                    }
                    "view" if from == Some(inner.status.host) => {
                        inner.status.view = Half::deserialize(&msg["view"]).ok();
                    }
                    "closed" => after.end = Some("The host closed the room.".into()),
                    _ => {}
                }
                inner.tell_game(In::Text(msg));
            }
        }
        after
    }

    /// The datagram session, for as long as the server offers it: again
    /// when it fails or is lost.
    async fn keep_datagrams(self: Arc<Self>, port: u16, path: String) {
        let mut failures = 0;
        let mine = || lock(&self.inner).offer.as_ref().is_some_and(|o| o.1 == path);
        let show = |way: Way| {
            lock(&self.inner).status.datagrams_way = way;
            self.changed();
        };
        show(Way::Opening);
        while mine() {
            let mut opened = None;
            match tokio::time::timeout(DATAGRAMS_WITHIN, self.datagram_session(port, &path)).await {
                Ok(Ok(c)) if mine() => {
                    opened = Some(Instant::now());
                    *lock(&self.datagrams) = Some(c.clone());
                    show(Way::On);
                    self.record("datagrams-open", json!({"failures": failures}));
                    while let Ok(d) = c.receive_datagram().await {
                        lock(&self.inner).tell_game(In::Binary(d.payload().to_vec(), Instant::now()));
                    }
                    *lock(&self.datagrams) = None;
                }
                Ok(Ok(_)) => break,
                Ok(Err(e)) if failures == 0 => {
                    tracing::info!(
                        error = format!("{e:#}"),
                        "no datagrams: the server's connection carries all"
                    );
                }
                _ => {}
            }
            if !mine() {
                break;
            }
            show(Way::Failed);
            if opened.is_some_and(|t| t.elapsed() >= DATAGRAMS_LASTED) {
                failures = 0;
            }
            // (The first of a row is told, not each try after it.)
            if failures == 0 {
                self.record("datagrams-failed", json!({"opened": opened.is_some()}));
            }
            let wait = DATAGRAMS_AFTER[failures.min(DATAGRAMS_AFTER.len() - 1)];
            failures += 1;
            tokio::time::sleep(Duration::from_secs(wait)).await;
        }
        show(Way::Off);
    }

    async fn datagram_session(&self, port: u16, path: &str) -> anyhow::Result<wtransport::Connection> {
        use wtransport::{ClientConfig, Endpoint};
        let url = Url::parse(self.link.url())?;
        let host = url.host_str().context("no host")?;
        let config = ClientConfig::builder().with_bind_default().with_native_certs().build();
        Ok(Endpoint::client(config)?
            .connect(format!("https://{host}:{port}{path}"))
            .await?)
    }

    /// Recorded: the connection as it is.
    fn sum_up(&self) {
        let direct: Vec<Value> = lock(&self.peers).as_ref().map_or_else(Vec::new, |p| {
            let each = p.status().into_iter();
            each.map(|(to, s)| json!({"to": to, "state": s.state})).collect()
        });
        let data = {
            let inner = lock(&self.inner);
            let me = inner.status.members.iter().find(|m| m.id == inner.status.me);
            json!({
                "rtt": me.and_then(|m| m.rtt).map(f64::round),
                "rttWorst": inner.rtts.iter().copied().reduce(f64::max).map(f64::round),
                "datagrams": inner.status.datagrams_way,
                "direct": direct,
            })
        };
        self.record("connection", data);
    }

    fn close_datagrams(&self) {
        if let Some(c) = lock(&self.datagrams).take() {
            c.close(wtransport::VarInt::from_u32(0), b"left");
        }
    }

    /// The connection, until the room ends: why it did (empty: on purpose).
    async fn run(self: &Arc<Self>, ws: WebSocketStream<reqwest::Upgraded>, mut from: UnboundedReceiver<Do>) -> String {
        let (mut sink, mut stream) = ws.split();
        // Sent apart: a state takes a while to go, and what comes must not
        // wait for it.
        let sending = tokio::spawn(async move {
            while let Some(Do::Send(m)) = from.recv().await {
                if sink.send(m).await.is_err() {
                    return;
                }
            }
            let _ = sink.close().await;
        });
        let room = self.clone();
        let pings = tokio::spawn(async move {
            let mut even = false;
            let mut summed = Instant::now();
            loop {
                if summed.elapsed() >= SUM_EVERY {
                    summed = Instant::now();
                    room.sum_up();
                }
                room.send(&json!({"type": "ping", "t": now_ms()}));
                tokio::time::sleep(Duration::from_secs(1)).await;
                let mine = {
                    let inner = lock(&room.inner);
                    let me = inner.status.members.iter().find(|m| m.id == inner.status.me);
                    me.and_then(|m| m.rtt)
                };
                even = !even;
                if !even && let Some(ms) = mine {
                    room.send(&json!({"type": "rtt", "ms": ms.round()}));
                    room.changed();
                }
            }
        });
        let why = loop {
            let left = async {
                while !sending.is_finished() {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            };
            let msg = tokio::select! {
                m = stream.next() => m,
                () = left => break String::new(),
            };
            match msg {
                Some(Ok(Message::Text(t))) => {
                    let quiet = t.starts_with(r#"{"t":"#) || t.contains(r#""type":"pong""#);
                    let mut after = self.text(&t);
                    if let (Some(key), Some(app)) = (after.recorded.take(), self.app.upgrade()) {
                        app.record_room(Some((self.link.clone(), key)));
                    }
                    for v in &after.send {
                        self.send(v);
                    }
                    if after.join {
                        let inner = lock(&self.inner);
                        if let Some((line, _)) = &inner.relay {
                            self.join(&inner, line);
                        }
                    }
                    if after.peers {
                        self.sync_peers();
                    }
                    if let Some(p) = &*lock(&self.peers) {
                        if let Some((from, m)) = after.rtc {
                            p.handle(from, m);
                        }
                        if let Some(ice) = after.ice {
                            p.refreshed(&ice);
                        }
                    }
                    if after.close_datagrams {
                        self.close_datagrams();
                    }
                    if after.offer {
                        let offer = lock(&self.inner).offer.clone();
                        if let Some((port, path)) = offer {
                            self.runtime.spawn(self.clone().keep_datagrams(port, path));
                        }
                    }
                    if after.link {
                        self.take_links();
                    }
                    if let (Some(on), Some(app)) = (after.game, self.app.upgrade()) {
                        app.room_game(self, on).await;
                    }
                    if let Some(why) = after.end {
                        break why;
                    }
                    if !quiet {
                        self.changed();
                    }
                }
                Some(Ok(Message::Binary(b))) => {
                    lock(&self.inner).tell_game(In::Binary(b.to_vec(), Instant::now()));
                }
                Some(Ok(Message::Close(_)) | Err(_)) | None if self.leaving.load(Ordering::Relaxed) => {
                    break String::new();
                }
                gone @ (Some(Ok(Message::Close(_)) | Err(_)) | None) => {
                    let (code, reason) = match gone {
                        Some(Ok(Message::Close(Some(f)))) => (Some(u16::from(f.code)), f.reason.to_string()),
                        Some(Err(e)) => (None, e.to_string()),
                        _ => (None, String::new()),
                    };
                    self.record("room-lost", json!({"code": code, "reason": reason}));
                    break "The connection to the room was lost.".into();
                }
                Some(Ok(_)) => {}
            }
        };
        pings.abort();
        let _ = self.to.send(Do::Leave);
        {
            let mut inner = lock(&self.inner);
            inner.offer = None;
            // A host plays on, alone.
            inner.tell_game(In::Leave);
            inner.relay = None;
        }
        self.close_datagrams();
        self.close_peers();
        if let Some(app) = self.app.upgrade() {
            app.record_room(None);
        }
        let _ = tokio::time::timeout(Duration::from_secs(2), sending).await;
        why
    }
}

/// "a, b and c".
fn listed(said: &[String]) -> String {
    match said {
        [rest @ .., last] if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => said.concat(),
    }
}

fn offer(v: &Value) -> Option<(u16, String)> {
    let port = u16::try_from(v["port"].as_u64()?).ok()?;
    Some((port, v["path"].as_str()?.to_owned()))
}

/// "abc-def" → "ABCDEF".
fn clean_code(code: &str) -> String {
    // (Or the address given with it.)
    let code = code.trim().rsplit('/').next().unwrap_or_default();
    code.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

/// Opens a WebSocket at `path`.
async fn connect(link: &Link, path: &str) -> anyhow::Result<WebSocketStream<reqwest::Upgraded>> {
    let mut key = [0; 16];
    getrandom::fill(&mut key).map_err(|e| anyhow::anyhow!("no randomness: {e}"))?;
    // (HTTP/2 has no upgrades.)
    let http = reqwest::Client::builder()
        .user_agent(concat!("texel/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .http1_only()
        .build()?;
    let answer = http
        .get(format!("{}/api/{path}", link.url()))
        .bearer_auth(link.token())
        .header(header::CONNECTION, "Upgrade")
        .header(header::UPGRADE, "websocket")
        .header(header::SEC_WEBSOCKET_VERSION, "13")
        .header(
            header::SEC_WEBSOCKET_KEY,
            base64::engine::general_purpose::STANDARD.encode(key),
        )
        .send()
        .await
        .map_err(reqwest::Error::without_url)?;
    match answer.status() {
        StatusCode::SWITCHING_PROTOCOLS => {}
        StatusCode::NOT_FOUND => bail!("no open room has this code"),
        s => {
            let text = answer.text().await.unwrap_or_default();
            ensure!(text.is_empty(), "{text}");
            bail!("the server answered {s}");
        }
    }
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE))
        .max_frame_size(Some(MAX_MESSAGE));
    Ok(WebSocketStream::from_raw_socket(answer.upgrade().await?, Role::Client, Some(config)).await)
}

/// The hash members know their own discs by: each file's size, its first
/// and last MiB. Those of a compressed image are its tracks'. Blocking.
pub(crate) fn disc_hash(game: &Game) -> anyhow::Result<String> {
    use sha2::Digest;
    const ENDS: u64 = 1 << 20;
    let mut cache = texel_library::images::Cache::default();
    let mut hash = sha2::Sha256::new();
    for f in &game.files {
        hash.update(format!("{};", f.size));
        let mut eat = |from: u64, to: u64| -> anyhow::Result<()> {
            let mut b = vec![0; usize::try_from(to - from)?];
            texel_library::scan::read_file(&mut cache, f, from, &mut b)?;
            hash.update(&b);
            Ok(())
        };
        eat(0, f.size.min(ENDS))?;
        if f.size > ENDS {
            eat(ENDS.max(f.size - ENDS), f.size)?;
        }
    }
    Ok(hex::encode(hash.finalize()))
}

impl App {
    pub(crate) fn room(&self) -> Option<Arc<Room>> {
        lock(&self.room).clone()
    }

    /// The room this application is in.
    pub fn room_status(&self) -> Option<RoomStatus> {
        self.room().map(|r| r.status())
    }

    /// Opens a room on the server, this member its host. Blocking.
    pub fn open_room(self: &Arc<Self>) -> anyhow::Result<()> {
        self.enter("netplay/host")
    }

    /// Joins the room of this code. Blocking.
    pub fn join_room(self: &Arc<Self>, code: &str) -> anyhow::Result<()> {
        let code = clean_code(code);
        ensure!(code.len() == 6, "a room's code has six letters and digits");
        self.enter(&format!("netplay/join/{code}"))
    }

    fn enter(self: &Arc<Self>, path: &str) -> anyhow::Result<()> {
        let link = self.need_link()?;
        let ws = self.runtime.block_on(connect(&link, path))?;
        self.leave_room();
        let (to, from) = unbounded_channel();
        let room = Arc::new(Room {
            inner: Mutex::default(),
            to,
            leaving: AtomicBool::new(false),
            datagrams: Mutex::default(),
            peers: Mutex::default(),
            link,
            app: Arc::downgrade(self),
            runtime: self.runtime.handle().clone(),
        });
        *lock(&self.room) = Some(room.clone());
        let app = Arc::downgrade(self);
        self.runtime.spawn(async move {
            let why = room.run(ws, from).await;
            let Some(app) = app.upgrade() else { return };
            {
                let mut now = lock(&app.room);
                // (Another took its place.)
                if !now.as_ref().is_some_and(|r| Arc::ptr_eq(r, &room)) {
                    return;
                }
                *now = None;
            }
            app.tell(Event::RoomEnded { why });
        });
        Ok(())
    }

    /// Says something in the room.
    pub fn say(&self, text: &str) {
        if let Some(r) = self.room() {
            r.say(text);
        }
    }

    /// Host: who holds the controllers.
    pub fn set_ports(&self, ports: Ports) {
        if let Some(r) = self.room() {
            r.set_ports(ports);
        }
    }

    /// Host: the screen is split (controller 1's half), or not.
    pub fn set_view(&self, view: Option<Half>) {
        if let Some(r) = self.room() {
            r.set_view(view);
        }
    }

    /// Host: the room's settings; those not given stay.
    pub fn set_room_settings(&self, rollback: Option<bool>, datagrams: Option<bool>, direct: Option<bool>) {
        if let Some(r) = self.room() {
            r.set_settings(rollback, datagrams, direct);
        }
    }

    pub fn leave_room(&self) {
        if let Some(r) = self.room() {
            r.leave();
        }
    }

    /// The room's game changed: names it, and tells the interface of it when
    /// there is something for it to do.
    async fn room_game(self: &Arc<Self>, room: &Arc<Room>, on: bool) {
        let host = room.is_host();
        let Some(game) = room.game().filter(|_| on) else {
            if host {
                // The room is open: a game running already is its.
                let app = self.clone();
                self.runtime.spawn_blocking(move || app.share_running());
            } else {
                self.tell(Event::RoomGame { title: None });
            }
            return;
        };
        let title = self.room_title(&game).await;
        lock(&room.inner).status.title = Some(title.clone());
        if host {
            self.attach_running(room, &game);
        } else {
            self.tell(Event::RoomGame { title: Some(title) });
        }
    }

    async fn room_title(&self, game: &RoomGame) -> String {
        #[derive(Deserialize)]
        struct Named {
            title: String,
        }
        if let Some(l) = &game.local {
            return l.title.clone().unwrap_or_else(|| "A disc".into());
        }
        if let Some(e) = self.games().into_iter().find(|e| e.server.as_ref() == Some(&game.game)) {
            return e.title;
        }
        let named = match self.link() {
            Some(l) => l.json::<Named>(&format!("games/{}", game.game)).await.ok(),
            None => None,
        };
        named.map_or_else(|| "A game".into(), |n| crate::shown_title(&n.title))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_as_people_give_them() {
        assert_eq!(clean_code(" abc-d2f "), "ABCD2F");
        assert_eq!(clean_code("https://texel.example.com/#/join/ABC-D2F"), "ABCD2F");
    }

    #[test]
    fn a_web_hosts_game_is_read_and_ours_written_as_theirs() {
        let theirs = json!({"type": "game", "game": "g1", "bios": "b1", "local": null, "epoch": 2, "codes": {
            "codes": [{"name": "Lives", "body": "80001234 0063", "activation": "StartFrame"}],
            "overclock": 300, "ramMiB": 8, "wide": true, "noGteWidescreen": true}});
        let game: RoomGame = serde_json::from_value(theirs.clone()).unwrap();
        let (codes, wide) = game.codes.clone().unwrap().player();
        assert!(wide && codes.overclock == Some(300) && codes.ram_mib == Some(8));
        assert_eq!(codes.codes[0].2, Activation::StartFrame);
        assert_eq!(
            serde_json::to_value(CodeSet::new(&codes, wide)).unwrap(),
            theirs["codes"]
        );
        let none = CodeSet::new(&Codes::default(), false);
        assert_eq!(none.player().0, Codes::default());
    }

    #[test]
    fn a_members_cartridge_is_read_but_never_told_with_the_game() {
        let theirs = json!({"type": "game", "game": "rom-0a1b2c3d-8000", "bios": "", "codes": null, "epoch": 1,
            "local": {"console": "gb", "title": "Red", "serial": null, "size": 32768, "hash": "rom-0a1b2c3d-8000",
                "biosName": null},
            "links": [{"id": 1, "by": 2, "game": "g2", "local": null}, {"id": 4, "by": 3, "game": ""}]});
        let game: RoomGame = serde_json::from_value(theirs.clone()).unwrap();
        let links: Vec<_> = game.links.iter().map(|l| (l.id, l.by, l.game.as_str())).collect();
        assert_eq!(links, [(1, 2, "g2"), (4, 3, "")]);
        let ours = serde_json::to_value(&game).unwrap();
        assert!(ours.get("links").is_none());
        assert_eq!(ours["local"], theirs["local"]);
    }

    #[test]
    fn discs_are_known_by_their_files_ends() {
        use sha2::Digest;
        let dir = tempfile::tempdir().unwrap();
        // More than a MiB, less than two: the ends do not cover it twice.
        let data: Vec<u8> = (0..1_500_000u32).map(|i| (i * 7) as u8).collect();
        std::fs::write(dir.path().join("a.iso"), &data).unwrap();
        let game = Game {
            id: "x".into(),
            console: Platform::Ps2,
            rel: "a.iso".into(),
            files: vec![texel_library::scan::GameFile {
                name: "a.iso".into(),
                path: dir.path().join("a.iso"),
                rel: "a.iso".into(),
                size: data.len() as u64,
                mtime: 0,
                virt: None,
            }],
            cue: None,
            serial: None,
            volume_id: None,
            error: None,
            other_console: false,
            sbi: None,
            overrides: None,
            overrides_error: None,
            net_yaroze: false,
            crc: None,
        };
        // (local-disc.ts's `hashDisc`.)
        let whole = [b"1500000;", &data[..]].concat();
        assert_eq!(disc_hash(&game).unwrap(), hex::encode(sha2::Sha256::digest(whole)));
    }
}
