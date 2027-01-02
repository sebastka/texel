//! Netplay rooms: browsers running the same game in step, exchanging their
//! controllers' input. The server gathers them under a short code, routes
//! their messages (to everyone, or to one member) and keeps the room's
//! chat. It does not look at the game messages.
//!
//! A room is a session: it opens without a game, its host starts one
//! (`load`), changes it or stops it, and when the host leaves, the first
//! member with an account takes over (without one, the room closes; in a
//! room opened while visitors were allowed, and not playing a library
//! game, the first member). Each change starts a new epoch: the browsers
//! drop messages of earlier ones.
//!
//! A room plays a game of the library, or a disc each member supplies from
//! their computer (`local`: its identity, which their pages check). Its
//! code grants a library game's disc and BIOS to its members; a local
//! disc's room grants nothing of the library but its BIOS, when the host
//! who loaded it has an account. Visitors (`Settings::visitors`) open
//! rooms of local discs only.
//!
//! Text messages are JSON objects. The server stamps them with `from` (the
//! sender's member id) and sends them to the member in `to`, or to every
//! other member. It answers `ping` itself, keeps `chat` messages, which go
//! to everyone, the sender included, and handles `load` and `settings`
//! (the host's choice of rollback and datagrams for the room). Binary messages
//! start with two bytes, `to` (255: everyone else) and `from`, stamped by
//! the server.
//!
//! Members may also send their inputs as datagrams (`webtransport`): the
//! server stamps them as binary messages and forwards them to the members
//! that have a datagram session, the WebSocket carrying everything still.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::Json;
use axum::body::Bytes;
use axum::extract::ws::{Message, Utf8Bytes, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::auth::Viewer;
use crate::library::Platform;
use crate::state::AppState;

/// Unambiguous characters: no 0/O, 1/I/L.
const ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";
const CODE_LEN: usize = 6;
const MAX_ROOMS: usize = 100;
/// Members of a room, host included.
const MAX_MEMBERS: usize = 8;
const MAX_NAME: usize = 24;
const MAX_CHAT: usize = 500;
/// Chat lines kept for members who join later.
const CHAT_HISTORY: usize = 100;
/// The largest message: the game's state, sent to members who join.
pub const MAX_MESSAGE: usize = 32 << 20;
/// Messages queued for a member; one that falls this far behind is dropped.
const QUEUE: usize = 4096;
/// Keeps idle connections open through proxies.
const PING_EVERY: Duration = Duration::from_secs(10);
/// Browsers send something every second: a silent one is gone (or its page
/// frozen in the back/forward cache, where its socket may stay open).
const SILENT: Duration = Duration::from_secs(30);
const EVERYONE: u8 = 255;
/// The largest datagram forwarded (QUIC's start under any path's MTU).
const MAX_DATAGRAM: usize = 1200;
/// The member who opens a room.
const OPENER: u8 = 0;
/// Rooms opened by visitors at once (the relay is the server's cost).
const MAX_VISITOR_ROOMS: usize = 20;
/// A local disc's identity, as JSON, at most.
const MAX_LOCAL: usize = 1024;

#[derive(Default)]
pub struct Rooms(Mutex<HashMap<String, Room>>);

/// A game a room plays, and its BIOS: what the room's code grants; and the
/// cheat and patch codes the host plays it with, which everyone runs (they
/// change what the game computes), as the host sent them.
struct Playing {
    game: String,
    bios: String,
    codes: Value,
    /// A disc each member supplies (not the library's `game`): its
    /// identity (console, title, serial, size, hash), as the host sent it.
    local: Option<Value>,
    /// The consoles linked to the host's, one a member.
    links: Vec<Linked>,
}

/// A member's console, linked to the host's.
struct Linked {
    /// Of its own in the room.
    id: u32,
    /// Who brought it: it leaves with them.
    by: u8,
    /// As `Playing::game` and `Playing::local`; empty: none, the first
    /// console sends this one a game.
    game: String,
    local: Option<Value>,
}

impl Linked {
    /// As every member is told.
    fn told(&self) -> Value {
        json!({ "id": self.id, "by": self.by, "game": self.game, "local": self.local })
    }
}

/// Consoles linked from which on a room has no rollback: each more of them
/// would run again and again.
const TOO_MANY_TO_GO_BACK: usize = 2;

impl Playing {
    /// A Game Boy Advance, which three others can be linked to, and they
    /// need no cartridge: some of its games are sent over the cable. (Any
    /// other Game Boy, one.)
    fn is_advance(&self, lib: &crate::library::Library) -> bool {
        self.is_on(Platform::Gba, lib)
    }

    fn is_on(&self, console: Platform, lib: &crate::library::Library) -> bool {
        match &self.local {
            Some(l) => l["console"] == console.key(),
            None => lib.game(&self.game).is_some_and(|g| g.console == console),
        }
    }

    /// Whether as many are linked as can be, not counting `from`'s.
    fn is_full(&self, lib: &crate::library::Library, from: u8) -> bool {
        let most = match () {
            () if self.is_advance(lib) => 3,
            // Game Boy cartridges, in its controllers.
            () if self.is_on(Platform::N64, lib) => 4,
            () => 1,
        };
        self.links.iter().filter(|l| l.by != from).count() >= most
    }

    /// A member's console goes (or the one `of` that id), and another comes:
    /// its id, its game, and the identity of a local one.
    fn change(&mut self, by: u8, of: Option<u64>, new: Option<(u32, String, Option<Value>)>) {
        self.links.retain(|l| match of {
            Some(id) => u64::from(l.id) != id,
            None => l.by != by,
        });
        if let Some((id, game, local)) = new {
            self.links.push(Linked { id, by, game, local });
        }
    }

    /// The links, as every member is told.
    fn told(&self) -> Value {
        self.links.iter().map(Linked::told).collect()
    }

    /// Whether the room's code lets its members read `game` or `bios`:
    /// a library game's both; a local disc's BIOS only when the host who
    /// loaded it has an account (`bios_granted`).
    fn grants(&self, game: Option<&str>, bios: Option<&str>, bios_granted: bool) -> bool {
        // Another console's cartridge, of the library: as the first.
        if let (Some(g), None) = (game, bios)
            && !g.is_empty()
            && self.links.iter().any(|l| l.local.is_none() && l.game == g)
        {
            return true;
        }
        match &self.local {
            None => game.is_none_or(|g| self.game == g) && bios.is_none_or(|b| self.bios == b),
            Some(_) => game.is_none() && bios_granted && bios.is_some_and(|b| self.bios == b),
        }
    }
}

/// The codes a room plays with, at most (as JSON).
const MAX_CODES: usize = 256 << 10;

struct Room {
    /// None while the host chooses.
    playing: Option<Playing>,
    /// The member who changes the game and hands out the controllers.
    host: u8,
    /// Counts the changes of game and of host.
    epoch: u32,
    /// Ids are not reused: inputs and controller owners refer to them.
    next_id: u8,
    members: BTreeMap<u8, Member>,
    chat: VecDeque<Value>,
    /// Members run ahead and go back when an input differs (rollback),
    /// rather than wait for every input. The host's choice (on at first):
    /// changed during a game, it starts a new epoch, members starting
    /// their sessions again on the machine they run (guests from the
    /// host's state).
    rollback: bool,
    /// Members send their inputs as datagrams too, where the server listens
    /// for them (see `webtransport`). The host's choice (on at first, where
    /// it listens): members open or close their sessions as it changes.
    datagrams: bool,
    /// Members also send their inputs to each other directly (WebRTC data
    /// channels, see `ice`). The host's choice (on at first, where offered).
    direct: bool,
    /// Direct connections are offered: the server has STUN or TURN, and the
    /// room was opened by a user, or by a visitor while the administrators'
    /// `visitors_direct` was on.
    direct_offered: bool,
    /// Visitors were allowed when the room was opened: one may take over
    /// a room without a library game.
    visitors: bool,
    /// Opened by a visitor (counted against `MAX_VISITOR_ROOMS`).
    by_visitor: bool,
    /// A visitor's room: their address, as limits count it (see `limits`).
    address: Option<std::net::IpAddr>,
    /// The host who loaded the game has an account (see `Playing::grants`).
    bios_granted: bool,
    /// Its session, when it is recorded (see `diagnostics`).
    recorded: Option<String>,
    /// The last id of a linked console.
    linked: u32,
}

struct Member {
    name: String,
    /// Signed in: may become the host.
    registered: bool,
    tx: mpsc::Sender<Message>,
    /// Opens this member's datagram session (see `webtransport`).
    token: String,
    datagrams: Option<wtransport::Connection>,
    /// May use the TURN relay: gets logins for it.
    relay: bool,
}

impl Member {
    fn new(name: String, registered: bool, tx: mpsc::Sender<Message>) -> Self {
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).expect("the OS random number generator");
        Self {
            name,
            registered,
            tx,
            token: hex::encode(bytes),
            datagrams: None,
            relay: false,
        }
    }
}

impl Drop for Member {
    fn drop(&mut self) {
        if let Some(c) = &self.datagrams {
            c.close(wtransport::VarInt::from_u32(0), b"left");
        }
    }
}

impl Room {
    fn send(&self, to: u8, msg: Message) -> Result<(), ()> {
        match self.members.get(&to) {
            Some(m) => match m.tx.try_send(msg) {
                Err(mpsc::error::TrySendError::Full(_)) => Err(()),
                _ => Ok(()),
            },
            None => Ok(()),
        }
    }

    /// Sends to every member but `except`. Members too far behind are
    /// returned, to be dropped.
    fn broadcast(&self, except: Option<u8>, msg: &Message) -> Vec<u8> {
        self.members
            .iter()
            .filter(|(id, _)| Some(**id) != except)
            .filter(|(_, m)| matches!(m.tx.try_send(msg.clone()), Err(mpsc::error::TrySendError::Full(_))))
            .map(|(id, _)| *id)
            .collect()
    }

    fn roster(&self) -> Value {
        Value::Array(
            self.members
                .iter()
                .map(|(id, m)| json!({ "id": id, "name": m.name, "registered": m.registered }))
                .collect(),
        )
    }

    /// Too many consoles are linked for rollback, which the host's choice
    /// waits for.
    fn held_back(&self) -> bool {
        self.playing
            .as_ref()
            .is_some_and(|p| p.links.len() >= TOO_MANY_TO_GO_BACK)
    }

    /// Whether members go back, now.
    fn goes_back(&self) -> bool {
        self.rollback && !self.held_back()
    }

    /// The settings, as every member is told.
    fn settings(&self) -> Value {
        json!({
            "type": "settings",
            "rollback": self.goes_back(),
            "rollbackHeld": self.held_back(),
            "datagrams": self.datagrams,
            "direct": self.direct,
            "epoch": self.epoch,
        })
    }

    /// The game, as every member is told when it changes; with rollback as it
    /// is then: the consoles that held it back are gone.
    fn game(&self) -> Value {
        let playing = self.playing.as_ref();
        json!({
            "type": "game",
            "game": playing.map(|p| &p.game),
            "bios": playing.map(|p| &p.bios),
            "codes": playing.map(|p| &p.codes),
            "local": playing.and_then(|p| p.local.as_ref()),
            "epoch": self.epoch,
            "rollback": self.goes_back(),
            "rollbackHeld": self.held_back(),
        })
    }

    /// Changes the links, and tells everyone: the settings first when that
    /// turns rollback off or on (a new epoch: what is sent about the new
    /// link is then of it). `change` is given an id for a new one.
    fn link(&mut self, change: impl FnOnce(&mut Playing, u32)) -> Vec<u8> {
        let (went_back, was_held) = (self.goes_back(), self.held_back());
        let Some(playing) = &mut self.playing else {
            return Vec::new();
        };
        self.linked += 1;
        change(playing, self.linked);
        let told = json!({ "type": "link", "links": playing.told() });
        let mut slow = Vec::new();
        if self.held_back() != was_held {
            if self.goes_back() != went_back {
                self.epoch += 1;
            }
            slow = self.broadcast(None, &text(&self.settings()));
        }
        slow.extend(self.broadcast(None, &text(&told)));
        slow
    }

    /// Who takes over from the host: the first other member with an
    /// account; else, in a room open to visitors that plays no library
    /// game, the first other member.
    fn successor(&self) -> Option<u8> {
        let others = || self.members.iter().filter(|(id, _)| **id != self.host);
        let library = self.playing.as_ref().is_some_and(|p| p.local.is_none());
        others()
            .find(|(_, m)| m.registered)
            .or_else(|| others().next().filter(|_| self.visitors && !library))
            .map(|(id, _)| *id)
    }
}

/// The port members open their datagram sessions at, when the server
/// listens for them.
fn datagram_port(state: &AppState) -> Option<u16> {
    state.datagram_port.get().copied()
}

/// Where a member opens its datagram session, at `port`.
fn datagram_session(port: u16, member: &Member) -> Value {
    json!({ "port": port, "path": format!("{}?token={}", crate::webtransport::PATH, member.token) })
}

impl Rooms {
    /// A room of `members` without connections (tests): their tokens.
    #[cfg(test)]
    pub fn test_room(&self, code: &str, members: u8) -> Vec<String> {
        let members: BTreeMap<u8, Member> = (0..members)
            .map(|id| (id, Member::new(format!("P{id}"), true, mpsc::channel(QUEUE).0)))
            .collect();
        let tokens = members.values().map(|m| m.token.clone()).collect();
        let room = Room {
            playing: None,
            host: OPENER,
            epoch: 0,
            next_id: members.len() as u8,
            members,
            chat: VecDeque::new(),
            rollback: false,
            datagrams: true,
            direct: false,
            direct_offered: false,
            visitors: false,
            by_visitor: false,
            address: None,
            bios_granted: false,
            recorded: None,
            linked: 0,
        };
        self.lock().insert(code.to_owned(), room);
        tokens
    }

    /// The room and member a datagram session's token is for, and whether
    /// the room has datagrams on.
    pub fn member_by_token(&self, token: &str) -> Option<(String, u8, bool)> {
        self.lock().iter().find_map(|(code, room)| {
            room.members
                .iter()
                .find(|(_, m)| m.token == token)
                .map(|(id, _)| (code.clone(), *id, room.datagrams))
        })
    }

    /// A member's datagram session opened (replacing one before): false
    /// when the member is gone.
    pub fn attach_datagrams(&self, code: &str, id: u8, connection: wtransport::Connection) -> bool {
        let mut rooms = self.lock();
        // Turned off meanwhile: not attached.
        let Some(member) = rooms
            .get_mut(code)
            .filter(|r| r.datagrams)
            .and_then(|r| r.members.get_mut(&id))
        else {
            return false;
        };
        if let Some(old) = member.datagrams.replace(connection) {
            old.close(wtransport::VarInt::from_u32(0), b"replaced");
        }
        true
    }

    /// A member's datagram session closed (unless another replaced it).
    pub fn detach_datagrams(&self, code: &str, id: u8, stable_id: usize) {
        let mut rooms = self.lock();
        if let Some(member) = rooms.get_mut(code).and_then(|r| r.members.get_mut(&id))
            && member.datagrams.as_ref().is_some_and(|c| c.stable_id() == stable_id)
        {
            member.datagrams = None;
        }
    }

    /// Forwards a member's datagram (a binary message to everyone else,
    /// stamped as such) to the members with a datagram session. False when
    /// the member is gone.
    pub fn forward_datagram(&self, code: &str, from: u8, payload: &[u8]) -> bool {
        let rooms = self.lock();
        let Some(room) = rooms.get(code).filter(|r| r.members.contains_key(&from)) else {
            return false;
        };
        // Turned off: dropped (the pages close their sessions).
        if !room.datagrams || payload.len() < 3 || payload.len() > MAX_DATAGRAM || payload[0] != EVERYONE {
            return true;
        }
        let mut data = payload.to_vec();
        data[1] = from;
        for (id, m) in &room.members {
            if *id != from
                && let Some(c) = &m.datagrams
            {
                // Lost like any datagram when it cannot go.
                let _ = c.send_datagram(&data);
            }
        }
        true
    }

    /// Whether room `code` is open and plays this game (or uses this
    /// BIOS): what its code lets a player without an account read.
    pub fn grants(&self, code: &str, game: Option<&str>, bios: Option<&str>) -> bool {
        (game.is_some() || bios.is_some())
            && self
                .lock()
                .get(&normalise(code))
                .is_some_and(|r| r.playing.as_ref().is_some_and(|p| p.grants(game, bios, r.bios_granted)))
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, Room>> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// "abc-def" → "ABCDEF".
fn normalise(code: &str) -> String {
    code.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

/// A display name: no control characters, at most MAX_NAME characters.
fn clean_name(name: &str) -> String {
    let name: String = name.chars().filter(|c| !c.is_control()).take(MAX_NAME).collect();
    let name = name.trim();
    if name.is_empty() {
        "Player".to_owned()
    } else {
        name.to_owned()
    }
}

fn new_code() -> String {
    let mut bytes = [0u8; CODE_LEN];
    // Without randomness the code would be guessable: fail loudly.
    getrandom::fill(&mut bytes).expect("the OS random number generator");
    bytes
        .iter()
        .map(|b| char::from(ALPHABET[usize::from(*b) % ALPHABET.len()]))
        .collect()
}

fn text(value: &Value) -> Message {
    Message::Text(Utf8Bytes::from(value.to_string()))
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Whether rooms can play this game with this BIOS: a game of the
/// library with a BIOS of its console (the PlayStation's or the PS2's), or a
/// cartridge, which needs none (a Game Boy Advance may have its own).
fn playable(lib: &crate::library::Library, game: &str, bios: &str) -> bool {
    if bios.is_empty() {
        return lib.game(game).is_some_and(|g| on_cartridge(g.console));
    }
    lib.game(game)
        .zip(lib.bios(bios))
        .is_some_and(|(g, b)| g.console == b.console && takes_bios(g.console))
}

/// The consoles a room gives a BIOS: of those with cartridges, the Game Boy
/// Advance only, which can also do without.
fn takes_bios(p: Platform) -> bool {
    !on_cartridge(p) || p == Platform::Gba
}

/// The consoles whose cartridges rooms play.
fn on_cartridge(p: Platform) -> bool {
    matches!(
        p,
        Platform::Gb | Platform::Gbc | Platform::Gba | Platform::Nes | Platform::Snes | Platform::N64
    )
}

/// A local disc's (or cartridge's) identity as the host sent it, checked and rebuilt from
/// its known fields only (nothing else is relayed): its console, and the
/// identity. `game` must be its hash.
fn local_identity(v: &Value, game: &str) -> Option<(Platform, Value)> {
    let o = v.as_object().filter(|_| v.to_string().len() <= MAX_LOCAL)?;
    let console = Platform::ALL
        .into_iter()
        .find(|p| o.get("console").and_then(Value::as_str) == Some(p.key()))
        .filter(|p| on_cartridge(*p) || p.console().is_some())?;
    let text = |k: &str, max: usize| match o.get(k) {
        None | Some(Value::Null) => Some(Value::Null),
        Some(Value::String(s)) if s.len() <= max && !s.chars().any(char::is_control) => Some(Value::from(s.as_str())),
        _ => None,
    };
    let hash = o.get("hash")?.as_str().filter(|h| {
        if on_cartridge(console) {
            crate::api::rom_key(h).is_some()
        } else {
            is_hex(h)
        }
    })?;
    if hash != game {
        return None;
    }
    let identity = json!({
        "console": console,
        "title": text("title", 128)?,
        "serial": text("serial", 32)?,
        "size": o.get("size")?.as_u64()?,
        "hash": hash,
        "biosName": text("biosName", 128)?,
    });
    Some((console, identity))
}

/// A SHA-256 in hex (a local disc's or BIOS's identity).
fn is_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// What a game to load is, from the library's side: `None` when it may
/// not be loaded (with why).
enum Loadable {
    /// A library game (its host needs an account).
    Library,
    /// A local disc, with its BIOS the library's (open-source or not) or
    /// the members' own (`local:<hash>`).
    Local {
        identity: Value,
        open_bios: bool,
        library_bios: bool,
    },
}

fn loadable(lib: &crate::library::Library, p: &LoadRequest) -> Result<Loadable, &'static str> {
    let Some(local) = &p.local else {
        return if playable(lib, &p.game, &p.bios) {
            Ok(Loadable::Library)
        } else {
            Err("Rooms play games from the library, with a BIOS of their console.")
        };
    };
    let (console, identity) = local_identity(local, &p.game).ok_or("This disc's description is not valid.")?;
    if on_cartridge(console) && p.bios.is_empty() {
        return Ok(Loadable::Local {
            identity,
            open_bios: false,
            library_bios: false,
        });
    }
    if !takes_bios(console) {
        return Err("This console's cartridges play without a BIOS.");
    }
    if let Some(hash) = p.bios.strip_prefix("local:").filter(|_| !on_cartridge(console)) {
        return if is_hex(hash) {
            Ok(Loadable::Local {
                identity,
                open_bios: false,
                library_bios: false,
            })
        } else {
            Err("This BIOS's description is not valid.")
        };
    }
    match lib.bios(&p.bios) {
        Some(b) if b.console == console => Ok(Loadable::Local {
            identity,
            open_bios: b.open_source(),
            library_bios: true,
        }),
        _ => Err("The BIOS is not one of the library's for this console."),
    }
}

/// A `load` message's game: none stops the game.
struct LoadRequest {
    game: String,
    bios: String,
    local: Option<Value>,
}

/// Why a room cannot be opened now, if it cannot: by a visitor when they
/// are not allowed, past the rooms' caps, past a visitor's address's
/// (`take`: counts this one against its hourly allowance).
fn refused(
    rooms: &Rooms,
    limits: &crate::limits::VisitorLimits,
    registered: bool,
    visitors: bool,
    client: Option<std::net::IpAddr>,
    take: bool,
) -> Option<Response> {
    let no = |status: StatusCode, why: &'static str| Some((status, why).into_response());
    if !registered && !visitors {
        return no(StatusCode::UNAUTHORIZED, "Rooms are opened with an account.");
    }
    let rooms = rooms.lock();
    if rooms.len() >= MAX_ROOMS {
        return no(
            StatusCode::SERVICE_UNAVAILABLE,
            "The server has as many rooms open as it can: try again later.",
        );
    }
    if registered {
        return None;
    }
    if rooms.values().filter(|r| r.by_visitor).count() >= MAX_VISITOR_ROOMS {
        return no(
            StatusCode::SERVICE_UNAVAILABLE,
            "The server has as many rooms opened without an account as it allows: try again later.",
        );
    }
    // A visitor's address: so many rooms at once, so many an hour.
    if client.is_some()
        && limits.rooms_at_once > 0
        && rooms.values().filter(|r| r.by_visitor && r.address == client).count() >= limits.rooms_at_once
    {
        return no(
            StatusCode::TOO_MANY_REQUESTS,
            "You have as many rooms open as players without an account may: close one first.",
        );
    }
    let allowed = if take {
        limits.rooms.allow(client)
    } else {
        limits.rooms.would_allow(client)
    };
    if !allowed {
        return no(
            StatusCode::TOO_MANY_REQUESTS,
            "You opened as many rooms as players without an account may in an hour: try again later.",
        );
    }
    None
}

/// Whether a room can be opened now (`refused`'s answer, as text): asked
/// before opening one, since a WebSocket refused tells the page nothing.
pub async fn may_host(
    State(state): State<Arc<AppState>>,
    viewer: Viewer,
    crate::limits::Client(client): crate::limits::Client,
) -> Response {
    let visitors = state.settings.read().await.visitors;
    refused(
        &state.rooms,
        &state.visitor_limits,
        viewer.user.is_some(),
        visitors,
        client,
        false,
    )
    .unwrap_or_else(|| StatusCode::NO_CONTENT.into_response())
}

/// Opens a room, without a game yet; its creator is member 0, the host,
/// under their account's name, or a visitor (when allowed) under the name
/// given.
pub async fn host(
    State(state): State<Arc<AppState>>,
    viewer: Viewer,
    crate::limits::Client(client): crate::limits::Client,
    Query(q): Query<JoinQuery>,
    ws: WebSocketUpgrade,
) -> Response {
    let (visitors, visitors_direct) = {
        let s = state.settings.read().await;
        (s.visitors, s.visitors_direct)
    };
    let registered = viewer.user.is_some();
    let direct_offered = state.ice.configured() && (registered || visitors_direct);
    if let Some(refused) = refused(&state.rooms, &state.visitor_limits, registered, visitors, client, true) {
        return refused;
    }
    let name = clean_name(viewer.user.as_ref().map_or(&q.name, |u| &u.name));
    let datagrams = datagram_port(&state);
    ws.max_message_size(MAX_MESSAGE).on_upgrade(move |socket| async move {
        let (tx, rx) = mpsc::channel(QUEUE);
        let code = {
            let mut rooms = state.rooms.lock();
            let code = std::iter::repeat_with(new_code)
                .find(|c| !rooms.contains_key(c))
                .expect("an endless iterator");
            let mut members = BTreeMap::new();
            let recorded = state.diagnostics.session("room", Some(&code));
            let who = crate::diagnostics::Who {
                member: OPENER,
                user: viewer.user.as_ref().map(|u| u.id),
                name: &name,
                address: client,
            };
            let key = recorded
                .as_deref()
                .and_then(|s| state.diagnostics.join(s, Some(&code), &who));
            let mut opener = Member::new(name, registered, tx);
            opener.relay = registered || visitors_direct;
            members.insert(OPENER, opener);
            let room = Room {
                playing: None,
                host: OPENER,
                epoch: 0,
                next_id: 1,
                members,
                chat: VecDeque::new(),
                rollback: true,
                datagrams: datagrams.is_some(),
                direct: direct_offered,
                direct_offered,
                visitors,
                by_visitor: !registered,
                address: if registered { None } else { client },
                bios_granted: false,
                recorded,
                linked: 0,
            };
            let ice = ice_servers(&state, &code, OPENER, &room);
            let _ = room.send(
                OPENER,
                text(&welcome(&code, OPENER, &room, datagrams, ice, key.as_deref())),
            );
            rooms.insert(code.clone(), room);
            code
        };
        tracing::info!(%code, visitor = !registered, "netplay room opened");
        // Visitors are not users: nothing to file it under.
        if let Some(user) = &viewer.user {
            let entry = crate::activity::Entry {
                detail: Some(&code),
                ..Default::default()
            };
            crate::activity::record(&state.db, user.id, crate::activity::Kind::OpenedRoom, entry).await;
        }
        member(socket, rx, &state, &code, OPENER).await;
    })
}

/// The room as it is, for a member arriving; with where to open its
/// datagram session (`datagrams`: the port, when the server listens for
/// them; offered when the room has them on), and the key its browser sends
/// what it records with (`diagnostics`), when the room is recorded.
fn welcome(code: &str, you: u8, room: &Room, datagrams: Option<u16>, ice: Value, diagnostics: Option<&str>) -> Value {
    let available = datagrams.is_some();
    let datagrams = datagrams
        .filter(|_| room.datagrams)
        .zip(room.members.get(&you))
        .map(|(port, m)| datagram_session(port, m));
    json!({
        "type": "welcome",
        "code": code,
        "you": you,
        "host": room.host,
        "game": room.playing.as_ref().map(|p| &p.game),
        "bios": room.playing.as_ref().map(|p| &p.bios),
        "codes": room.playing.as_ref().map(|p| &p.codes),
        "local": room.playing.as_ref().and_then(|p| p.local.as_ref()),
        "links": room.playing.as_ref().map_or_else(|| json!([]), Playing::told),
        "epoch": room.epoch,
        "members": room.roster(),
        "chat": room.chat,
        "rollback": room.goes_back(),
        "rollbackHeld": room.held_back(),
        "visitors": room.visitors,
        "datagrams": datagrams,
        "datagramsOn": room.datagrams,
        "datagramsAvailable": available,
        "directOn": room.direct,
        "directAvailable": room.direct_offered,
        "ice": ice,
        "diagnostics": diagnostics,
    })
}

/// The ICE servers for member `id` of room `code`, when the room offers
/// direct connections: with a TURN login if it may use the relay.
fn ice_servers(state: &AppState, code: &str, id: u8, room: &Room) -> Value {
    if !room.direct_offered {
        return Value::Null;
    }
    let relay = room.members.get(&id).is_some_and(|m| m.relay);
    state.ice.servers(&format!("texel-{code}-{id}"), relay)
}

/// How long the connection test's TURN login lasts.
const TEST_LOGIN: Duration = Duration::from_secs(600);

/// The ICE servers, for a user's connection test (their settings page):
/// none when the server offers no direct connections.
pub async fn ice(
    State(state): State<Arc<AppState>>,
    crate::auth::CurrentUser(user, _): crate::auth::CurrentUser,
) -> Response {
    let servers = state
        .ice
        .servers_for(&format!("texel-test-{}", user.id), true, TEST_LOGIN);
    (
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        Json(json!({ "ice": servers })),
    )
        .into_response()
}

#[derive(Serialize)]
pub struct RoomJson {
    game: Option<String>,
    bios: Option<String>,
    /// A disc each member supplies (see `Playing::local`).
    local: Option<Value>,
    host: String,
    members: usize,
    full: bool,
}

/// What a code leads to, before joining. The answer carries a cookie with
/// the code: it lets a player without an account read the room's BIOS and
/// disc (see `auth::Viewer`).
pub async fn room(State(state): State<Arc<AppState>>, Path(code): Path<String>) -> Response {
    let code = normalise(&code);
    let rooms = state.rooms.lock();
    match rooms.get(&code) {
        Some(r) => (
            [(axum::http::header::SET_COOKIE, state.auth.room_cookie(&code))],
            Json(RoomJson {
                game: r.playing.as_ref().map(|p| p.game.clone()),
                bios: r.playing.as_ref().map(|p| p.bios.clone()),
                local: r.playing.as_ref().and_then(|p| p.local.clone()),
                host: r.members.get(&r.host).map(|m| m.name.clone()).unwrap_or_default(),
                members: r.members.len(),
                full: r.members.len() >= MAX_MEMBERS || r.next_id == EVERYONE,
            }),
        )
            .into_response(),
        None => (StatusCode::NOT_FOUND, "no such room").into_response(),
    }
}

#[derive(Deserialize)]
pub struct JoinQuery {
    #[serde(default)]
    name: String,
}

/// Joins a room: under their account's name when signed in, else under the
/// name given.
pub async fn join(
    State(state): State<Arc<AppState>>,
    viewer: Viewer,
    crate::limits::Client(client): crate::limits::Client,
    Path(code): Path<String>,
    Query(q): Query<JoinQuery>,
    ws: WebSocketUpgrade,
) -> Response {
    let code = normalise(&code);
    match state.rooms.lock().get(&code) {
        None => return (StatusCode::NOT_FOUND, "no such room").into_response(),
        Some(r) if r.members.len() >= MAX_MEMBERS || r.next_id == EVERYONE => {
            return (StatusCode::CONFLICT, "the room is full").into_response();
        }
        Some(_) => {}
    }
    let datagrams = datagram_port(&state);
    let visitors_direct = state.settings.read().await.visitors_direct;
    ws.max_message_size(MAX_MESSAGE).on_upgrade(move |socket| async move {
        let (tx, rx) = mpsc::channel(QUEUE);
        let name = clean_name(viewer.user.as_ref().map_or(&q.name, |u| &u.name));
        let registered = viewer.user.is_some();
        let id = {
            let mut rooms = state.rooms.lock();
            let Some(room) = rooms.get_mut(&code) else { return };
            if room.members.len() >= MAX_MEMBERS || room.next_id == EVERYONE {
                return;
            }
            let id = room.next_id;
            room.next_id += 1;
            let mut arriving = Member::new(name.clone(), registered, tx);
            arriving.relay = registered || visitors_direct;
            room.members.insert(id, arriving);
            let who = crate::diagnostics::Who {
                member: id,
                user: viewer.user.as_ref().map(|u| u.id),
                name: &name,
                address: client,
            };
            let key = room
                .recorded
                .as_deref()
                .and_then(|s| state.diagnostics.join(s, Some(&code), &who));
            let ice = ice_servers(&state, &code, id, room);
            let _ = room.send(id, text(&welcome(&code, id, room, datagrams, ice, key.as_deref())));
            let joined = json!({ "type": "joined", "id": id, "name": name, "registered": registered });
            room.broadcast(Some(id), &text(&joined));
            id
        };
        tracing::info!(%code, id, "netplay member joined");
        // Guests without an account are not users: only a name.
        if let Some(user) = &viewer.user {
            let entry = crate::activity::Entry {
                detail: Some(&code),
                ..Default::default()
            };
            crate::activity::record(&state.db, user.id, crate::activity::Kind::JoinedRoom, entry).await;
        }
        member(socket, rx, &state, &code, id).await;
    })
}

/// Runs a member's connection, then removes it from the room (handing it
/// over, or closing it, when it is the host).
async fn member(socket: WebSocket, rx: mpsc::Receiver<Message>, state: &AppState, code: &str, id: u8) {
    let why = relay(socket, rx, state, code, id).await;
    leave(state, code, id, why);
}

fn leave(state: &AppState, code: &str, id: u8, why: &str) {
    let mut rooms = state.rooms.lock();
    let Some(room) = rooms.get_mut(code) else { return };
    let Some(gone) = room.members.remove(&id) else { return };
    // Their console goes with them.
    if room
        .playing
        .as_ref()
        .is_some_and(|p| p.links.iter().any(|l| l.by == id))
    {
        room.link(|p, _| p.links.retain(|l| l.by != id));
    }
    let record = |kind: &str, member: (u8, &str), data: Value| {
        state
            .diagnostics
            .room_event(room.recorded.as_deref(), code, Some(member), kind, data);
    };
    record("left", (id, &gone.name), json!({ "why": why, "host": id == room.host }));
    if id != room.host {
        room.broadcast(None, &text(&json!({ "type": "left", "id": id })));
        tracing::info!(%code, id, "netplay member left");
        return;
    }
    match room.successor() {
        Some(host) => {
            room.host = host;
            room.epoch += 1;
            room.broadcast(None, &text(&json!({ "type": "left", "id": id })));
            room.broadcast(None, &text(&json!({ "type": "host", "id": host, "epoch": room.epoch })));
            let name = room.members.get(&host).map_or("", |m| &m.name);
            state.diagnostics.room_event(
                room.recorded.as_deref(),
                code,
                Some((host, name)),
                "host",
                json!({ "epoch": room.epoch }),
            );
            tracing::info!(%code, id, host, "netplay host left: handed over");
        }
        None => {
            room.broadcast(None, &text(&json!({ "type": "closed" })));
            rooms.remove(code);
            tracing::info!(%code, "netplay room closed");
        }
    }
}

/// The host starts a game (`game` and `bios`), or stops it (`game` null):
/// everyone follows, in a new epoch.
async fn load(state: &AppState, code: &str, from: u8, msg: &serde_json::Map<String, Value>) -> Vec<u8> {
    let field = |k: &str| msg.get(k).and_then(Value::as_str).map(str::to_owned);
    let codes = msg
        .get("codes")
        .filter(|c| c.to_string().len() <= MAX_CODES)
        .cloned()
        .unwrap_or(Value::Null);
    let request = field("game").map(|game| LoadRequest {
        game,
        bios: field("bios").unwrap_or_default(),
        local: msg.get("local").filter(|v| !v.is_null()).cloned(),
    });
    let checked = match &request {
        Some(r) => Some(loadable(&state.library.read().await.clone(), r)),
        None => None,
    };
    let mut rooms = state.rooms.lock();
    let Some(room) = rooms.get_mut(code) else {
        return Vec::new();
    };
    let registered = room.members.get(&from).is_some_and(|m| m.registered);
    let refusal = if from != room.host {
        Some("Only the host changes the game.")
    } else {
        match &checked {
            Some(Err(why)) => Some(*why),
            Some(Ok(Loadable::Library)) if !registered => {
                Some("Without an account, rooms play discs from your computer.")
            }
            Some(Ok(Loadable::Local {
                open_bios: false,
                library_bios: true,
                ..
            })) if !registered => Some("Without an account, the BIOS is an open-source one or your own."),
            _ => None,
        }
    };
    if let Some(why) = refusal {
        let msg = text(&json!({ "type": "error", "text": why }));
        return room.send(from, msg).err().map(|()| vec![from]).unwrap_or_default();
    }
    room.playing = request.zip(checked).map(|(r, c)| Playing {
        game: r.game,
        bios: r.bios,
        codes,
        local: match c {
            Ok(Loadable::Local { identity, .. }) => Some(identity),
            _ => None,
        },
        links: Vec::new(),
    });
    // A local disc's library BIOS is granted when its host has an account.
    room.bios_granted = registered;
    room.epoch += 1;
    let game = room.playing.as_ref().map(|p| p.game.as_str());
    tracing::info!(%code, game = game.unwrap_or("none"), "netplay game changed");
    let host = room.members.get(&from).map_or("", |m| &m.name);
    state.diagnostics.room_event(
        room.recorded.as_deref(),
        code,
        Some((from, host)),
        "game-changed",
        json!({ "game": game, "epoch": room.epoch }),
    );
    room.broadcast(None, &text(&room.game()))
}

/// A member links its console to the host's, with its cartridge (`game`, as
/// in `load`; empty: without one), instead of the one it linked; or takes it
/// away (`game` null), as the host may do with anyone's (`id`): everyone
/// hears of it.
async fn link(state: &AppState, code: &str, from: u8, msg: &serde_json::Map<String, Value>) -> Vec<u8> {
    let request = msg.get("game").and_then(Value::as_str).map(|game| LoadRequest {
        game: game.to_owned(),
        bios: String::new(),
        local: msg.get("local").filter(|v| !v.is_null()).cloned(),
    });
    let lib = state.library.read().await.clone();
    let bare = request.as_ref().is_some_and(|r| r.game.is_empty());
    let checked = match &request {
        Some(r) if !bare => Some(loadable(&lib, r)),
        _ => None,
    };
    let mut rooms = state.rooms.lock();
    let Some(room) = rooms.get_mut(code) else {
        return Vec::new();
    };
    let registered = room.members.get(&from).is_some_and(|m| m.registered);
    let host = room.host;
    let refusal = match (&room.playing, &checked) {
        (None, _) => Some("No game is running to link a console to."),
        (Some(p), _) if !p.bios.is_empty() && !p.is_advance(&lib) => Some("This console has no link cable here."),
        (Some(p), _) if request.is_some() && p.is_full(&lib, from) => {
            Some("No more consoles can be linked to the host's.")
        }
        (Some(p), _) if bare && !p.is_advance(&lib) => Some("This console plays no game without a cartridge."),
        (_, Some(Err(why))) => Some(*why),
        // (The host's own game they may read already.)
        (Some(p), Some(Ok(Loadable::Library)))
            if !registered && (p.local.is_some() || request.as_ref().is_none_or(|r| r.game != p.game)) =>
        {
            Some("Without an account, rooms play games from your computer.")
        }
        _ => None,
    };
    if let Some(why) = refusal {
        let msg = text(&json!({ "type": "error", "text": why }));
        return room.send(from, msg).err().map(|()| vec![from]).unwrap_or_default();
    }
    let of = msg.get("id").and_then(Value::as_u64).filter(|_| from == host);
    let local = match checked {
        Some(Ok(Loadable::Local { identity, .. })) => Some(identity),
        _ => None,
    };
    room.link(|p, id| p.change(from, of, request.map(|r| (id, r.game, local))))
}

/// Routes one message from member `from`. Returns members to drop (their
/// queues are full).
fn route(state: &AppState, code: &str, from: u8, msg: Message) -> Vec<u8> {
    let mut rooms = state.rooms.lock();
    let Some(room) = rooms.get_mut(code) else {
        return Vec::new();
    };
    match msg {
        Message::Binary(bytes) if bytes.len() >= 2 => {
            let mut data = bytes.to_vec();
            let to = data[0];
            data[1] = from;
            let msg = Message::Binary(Bytes::from(data));
            if to == EVERYONE {
                room.broadcast(Some(from), &msg)
            } else {
                room.send(to, msg).err().map(|()| vec![to]).unwrap_or_default()
            }
        }
        Message::Text(raw) => {
            let Ok(Value::Object(mut obj)) = serde_json::from_str::<Value>(&raw) else {
                return Vec::new();
            };
            match obj.get("type").and_then(Value::as_str) {
                Some("ping") => {
                    let pong = json!({ "type": "pong", "t": obj.get("t").cloned().unwrap_or(Value::Null) });
                    room.send(from, text(&pong))
                        .err()
                        .map(|()| vec![from])
                        .unwrap_or_default()
                }
                Some("settings") => {
                    let slow = settings(room, from, &obj, datagram_port(state));
                    let now = json!({
                        "rollback": room.rollback, "datagrams": room.datagrams, "direct": room.direct, "epoch": room.epoch,
                    });
                    let name = room.members.get(&from).map_or("", |m| &m.name);
                    state
                        .diagnostics
                        .room_event(room.recorded.as_deref(), code, Some((from, name)), "settings", now);
                    slow
                }
                // A TURN login lasts some hours: a new one, to connect again.
                Some("ice") => {
                    let servers = ice_servers(state, code, from, room);
                    room.send(from, text(&json!({ "type": "ice", "ice": servers })))
                        .err()
                        .map(|()| vec![from])
                        .unwrap_or_default()
                }
                Some("chat") => {
                    let said: String = obj
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .chars()
                        .filter(|c| !c.is_control())
                        .take(MAX_CHAT)
                        .collect();
                    let said = said.trim();
                    if said.is_empty() {
                        return Vec::new();
                    }
                    let name = room.members.get(&from).map(|m| m.name.clone()).unwrap_or_default();
                    let line = json!({ "type": "chat", "from": from, "name": name, "text": said, "at": now_ms() });
                    room.chat.push_back(line.clone());
                    if room.chat.len() > CHAT_HISTORY {
                        room.chat.pop_front();
                    }
                    room.broadcast(None, &text(&line))
                }
                _ => {
                    obj.insert("from".to_owned(), Value::from(from));
                    let to = obj.get("to").and_then(Value::as_u64);
                    let msg = text(&Value::Object(obj));
                    match to.and_then(|t| u8::try_from(t).ok()) {
                        Some(to) => room.send(to, msg).err().map(|()| vec![to]).unwrap_or_default(),
                        None => room.broadcast(Some(from), &msg),
                    }
                }
            }
        }
        _ => Vec::new(),
    }
}

/// The host changes the room's settings (`rollback`, `datagrams`,
/// `direct`; any may be left out): everyone hears them. Rollback changed during a game
/// starts a new epoch (members start their sessions again, on the machine
/// they run). Datagrams turned on: each member is told where to open its
/// session (when the server listens); off: they are no longer forwarded,
/// and the pages close their sessions (closed here, a page would hear of
/// it before the setting, and take it for a failure).
fn settings(room: &mut Room, from: u8, msg: &serde_json::Map<String, Value>, port: Option<u16>) -> Vec<u8> {
    if from != room.host {
        let msg = text(&json!({ "type": "error", "text": "Only the host changes the room's settings." }));
        return room.send(from, msg).err().map(|()| vec![from]).unwrap_or_default();
    }
    let rollback = msg.get("rollback").and_then(Value::as_bool).unwrap_or(room.rollback);
    let datagrams = msg.get("datagrams").and_then(Value::as_bool).unwrap_or(room.datagrams) && port.is_some();
    let direct = msg.get("direct").and_then(Value::as_bool).unwrap_or(room.direct) && room.direct_offered;
    let went_back = room.goes_back();
    let datagrams_changed = datagrams != room.datagrams;
    room.rollback = rollback;
    if room.goes_back() != went_back && room.playing.is_some() {
        room.epoch += 1;
    }
    room.datagrams = datagrams;
    room.direct = direct;
    let mut slow = room.broadcast(None, &text(&room.settings()));
    if let Some(port) = port.filter(|_| datagrams && datagrams_changed) {
        for (id, m) in &room.members {
            let offer = text(&json!({ "type": "datagrams", "session": datagram_session(port, m) }));
            if let Err(mpsc::error::TrySendError::Full(_)) = m.tx.try_send(offer) {
                slow.push(*id);
            }
        }
    }
    slow
}

/// A `load` or `link` message, which the functions of these names handle
/// (they read the library): whether it is the second.
fn library_request(msg: &Message) -> Option<(bool, serde_json::Map<String, Value>)> {
    let Message::Text(raw) = msg else { return None };
    let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(raw) else {
        return None;
    };
    match obj.get("type").and_then(Value::as_str) {
        Some("load") => Some((false, obj)),
        Some("link") => Some((true, obj)),
        _ => None,
    }
}

/// Forwards the socket's messages to the room, and the room's to the
/// socket, until the member goes away: why it did.
async fn relay(
    mut socket: WebSocket,
    mut rx: mpsc::Receiver<Message>,
    state: &AppState,
    code: &str,
    id: u8,
) -> &'static str {
    let mut ping = tokio::time::interval(PING_EVERY);
    ping.tick().await;
    let mut heard = Instant::now();
    loop {
        tokio::select! {
            incoming = socket.recv() => match incoming {
                Some(Ok(msg @ (Message::Text(_) | Message::Binary(_)))) => {
                    heard = Instant::now();
                    let slow = match library_request(&msg) {
                        Some((false, obj)) => load(state, code, id, &obj).await,
                        Some((true, obj)) => link(state, code, id, &obj).await,
                        None => route(state, code, id, msg),
                    };
                    for slow in slow {
                        tracing::warn!(%code, id = slow, "netplay member too slow: dropping");
                        if slow == id {
                            return "too slow";
                        }
                        leave(state, code, slow, "too slow");
                    }
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                Some(Ok(Message::Close(_))) => return "closed by the page",
                Some(Err(_)) | None => return "connection lost",
            },
            outgoing = rx.recv() => match outgoing {
                Some(msg) => {
                    if socket.send(msg).await.is_err() {
                        return "connection lost";
                    }
                }
                // Removed from the room (closed, or too slow).
                None => return "removed",
            },
            _ = ping.tick() => {
                if heard.elapsed() > SILENT {
                    tracing::info!(%code, id, "netplay member silent: closing");
                    return "silent";
                }
                if socket.send(Message::Ping(Bytes::new())).await.is_err() {
                    return "connection lost";
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::Console;

    #[test]
    fn codes() {
        let code = new_code();
        assert_eq!(code.len(), CODE_LEN);
        assert!(code.bytes().all(|b| ALPHABET.contains(&b)));
        assert_eq!(normalise(" abc-d2f "), "ABCD2F");
    }

    #[test]
    fn visitor_limits() {
        use crate::limits::{Limiter, VisitorLimits};
        let limits = VisitorLimits {
            rooms_at_once: 2,
            rooms: Limiter::new(3, Duration::from_secs(3600)),
            requests: Limiter::new(0, Duration::from_secs(60)),
        };
        let rooms = Rooms::default();
        let (a, b) = (
            Some("203.0.113.7".parse().unwrap()),
            Some("203.0.113.8".parse().unwrap()),
        );
        let status = |r: Option<Response>| r.map(|r| r.status());
        // Visitors off: accounts only.
        assert_eq!(
            status(refused(&rooms, &limits, false, false, a, false)),
            Some(StatusCode::UNAUTHORIZED)
        );
        // Two rooms open from `a`: no third, whatever is left of its hour.
        for code in ["AAAAAA", "BBBBBB"] {
            assert!(refused(&rooms, &limits, false, true, a, true).is_none());
            let mut r = room(BTreeMap::new(), true);
            r.by_visitor = true;
            r.address = a;
            rooms.lock().insert(code.into(), r);
        }
        assert_eq!(
            status(refused(&rooms, &limits, false, true, a, true)),
            Some(StatusCode::TOO_MANY_REQUESTS)
        );
        // Others are not held back; users neither.
        assert!(refused(&rooms, &limits, false, true, b, false).is_none());
        assert!(refused(&rooms, &limits, true, true, a, true).is_none());
        // One closed: a third room, then none for the hour (3 an hour).
        rooms.lock().remove("AAAAAA");
        assert!(refused(&rooms, &limits, false, true, a, true).is_none());
        rooms.lock().remove("BBBBBB");
        assert_eq!(
            status(refused(&rooms, &limits, false, true, a, false)),
            Some(StatusCode::TOO_MANY_REQUESTS)
        );
        assert_eq!(
            status(refused(&rooms, &limits, false, true, a, true)),
            Some(StatusCode::TOO_MANY_REQUESTS)
        );
        // An unknown address (no connection info): no limits by address.
        assert!(refused(&rooms, &limits, false, true, None, true).is_none());
    }

    fn room(members: BTreeMap<u8, Member>, visitors: bool) -> Room {
        Room {
            playing: None,
            host: OPENER,
            epoch: 0,
            next_id: 4,
            members,
            chat: VecDeque::new(),
            rollback: false,
            datagrams: false,
            direct: false,
            direct_offered: false,
            visitors,
            by_visitor: false,
            address: None,
            bios_granted: false,
            recorded: None,
            linked: 0,
        }
    }

    #[test]
    fn room_settings() {
        // The host (0) and a guest (1), whose messages are read.
        let (tx0, mut rx0) = mpsc::channel(8);
        let (tx1, mut rx1) = mpsc::channel(8);
        let members = BTreeMap::from([
            (0, Member::new("H".into(), true, tx0)),
            (1, Member::new("G".into(), true, tx1)),
        ]);
        let mut r = room(members, false);
        let obj = |v: Value| v.as_object().unwrap().clone();
        let read = |rx: &mut mpsc::Receiver<Message>| match rx.try_recv() {
            Ok(Message::Text(t)) => serde_json::from_str::<Value>(&t).unwrap(),
            other => panic!("no message: {other:?}"),
        };
        // Only the host.
        assert!(settings(&mut r, 1, &obj(json!({ "rollback": true })), Some(4433)).is_empty());
        assert_eq!(read(&mut rx1)["type"], "error");
        assert!(!r.rollback);
        // No game: no new epoch.
        settings(&mut r, 0, &obj(json!({ "rollback": true })), Some(4433));
        assert!(r.rollback);
        assert_eq!(r.epoch, 0);
        assert_eq!(read(&mut rx1)["type"], "settings");
        let _ = read(&mut rx0);
        // During a game: a new epoch, everyone told.
        r.playing = Some(playing(false));
        settings(&mut r, 0, &obj(json!({ "rollback": false })), Some(4433));
        assert_eq!(r.epoch, 1);
        let told = read(&mut rx1);
        assert_eq!(
            (told["rollback"].as_bool(), told["epoch"].as_u64()),
            (Some(false), Some(1))
        );
        let _ = read(&mut rx0);
        // Datagrams on: each member told where to open its own session.
        settings(&mut r, 0, &obj(json!({ "datagrams": true })), Some(4433));
        assert_eq!(r.epoch, 1);
        assert_eq!(read(&mut rx1)["datagrams"], true);
        let offer = read(&mut rx1);
        assert_eq!(offer["type"], "datagrams");
        assert!(
            offer["session"]["path"]
                .as_str()
                .unwrap()
                .ends_with(&r.members[&1].token)
        );
        let _ = (read(&mut rx0), read(&mut rx0));
        // Off; and never on where the server does not listen.
        settings(&mut r, 0, &obj(json!({ "datagrams": false })), Some(4433));
        assert!(!r.datagrams);
        settings(&mut r, 0, &obj(json!({ "datagrams": true })), None);
        assert!(!r.datagrams);
        while rx1.try_recv().is_ok() {}
        // Direct connections: never on where not offered; else the host's
        // choice, without a new epoch.
        settings(&mut r, 0, &obj(json!({ "direct": true })), None);
        assert!(!r.direct);
        assert_eq!(read(&mut rx1)["direct"], false);
        r.direct_offered = true;
        settings(&mut r, 0, &obj(json!({ "direct": true })), None);
        assert!(r.direct);
        let told = read(&mut rx1);
        assert_eq!(
            (told["direct"].as_bool(), told["epoch"].as_u64()),
            (Some(true), Some(1))
        );
        settings(&mut r, 0, &obj(json!({ "rollback": true })), None);
        assert!(r.direct, "left out: kept");
    }

    fn member(registered: bool) -> Member {
        Member::new(String::new(), registered, mpsc::channel(1).0)
    }

    const HASH: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

    fn playing(local: bool) -> Playing {
        Playing {
            game: if local { HASH.to_owned() } else { "game".to_owned() },
            bios: "bios".to_owned(),
            codes: Value::Null,
            local: local.then(|| json!({ "hash": HASH })),
            links: Vec::new(),
        }
    }

    #[test]
    fn successors_have_accounts() {
        let mut room = room(
            BTreeMap::from([(OPENER, member(true)), (1, member(false)), (3, member(true))]),
            false,
        );
        assert_eq!(room.successor(), Some(3));
        room.members.remove(&3);
        assert_eq!(room.successor(), None);
    }

    /// In a room open to visitors, a visitor takes over when no member has
    /// an account, unless the room plays a library game.
    #[test]
    fn visitors_take_over_rooms_of_local_discs() {
        let mut room = room(BTreeMap::from([(OPENER, member(false)), (2, member(false))]), true);
        assert_eq!(room.successor(), Some(2));
        room.playing = Some(playing(true));
        assert_eq!(room.successor(), Some(2));
        room.playing = Some(playing(false));
        assert_eq!(room.successor(), None);
        room.members.insert(3, member(true));
        assert_eq!(room.successor(), Some(3));
        room.visitors = false;
        room.playing = None;
        room.members.remove(&3);
        assert_eq!(room.successor(), None);
    }

    /// A library game's room grants its disc and BIOS; a local disc's
    /// grants no game, and its library BIOS only when its host has an
    /// account.
    #[test]
    fn what_rooms_grant() {
        let lib = playing(false);
        assert!(lib.grants(Some("game"), None, false));
        assert!(lib.grants(None, Some("bios"), false));
        assert!(!lib.grants(Some("other"), None, true));
        let local = playing(true);
        assert!(!local.grants(Some(HASH), None, true));
        assert!(!local.grants(None, Some("bios"), false));
        assert!(local.grants(None, Some("bios"), true));
        assert!(!local.grants(None, Some("other"), true));
        // A second console's cartridge, next to the first.
        let mut two = playing(false);
        two.change(1, None, Some((1, "blue".to_owned(), None)));
        assert!(two.grants(Some("game"), None, false));
        assert!(two.grants(Some("blue"), None, false));
        two.change(2, None, Some((2, "rom-0123abcd-8000".to_owned(), Some(Value::Null))));
        assert!(!two.grants(Some("rom-0123abcd-8000"), None, false));
        // None in it.
        two.change(3, None, Some((3, String::new(), None)));
        assert!(!two.grants(Some(""), None, false));
        assert!(two.grants(Some("blue"), None, false));
        two.change(1, None, None);
        assert!(!two.grants(Some("blue"), None, false));
    }

    /// One console a member; three linked have no rollback, whatever the
    /// host chose, until one goes.
    #[test]
    fn linked_consoles() {
        let (tx, mut rx) = mpsc::channel(20);
        let host = Member::new("Host".into(), true, tx);
        let mut r = room(BTreeMap::from([(OPENER, host)]), false);
        r.rollback = true;
        assert!(r.link(|_, _| ()).is_empty() && rx.try_recv().is_err());
        r.playing = Some(playing(false));
        let mut told = || match rx.try_recv() {
            Ok(Message::Text(t)) => serde_json::from_str::<Value>(&t).unwrap(),
            _ => Value::Null,
        };
        let bare = |id| Some((id, String::new(), None));
        r.link(|p, id| p.change(1, None, bare(id)));
        let first = told();
        assert_eq!(
            first["links"][0],
            json!({ "id": 1, "by": 1, "game": "", "local": null })
        );
        // Another instead.
        r.link(|p, id| p.change(1, None, bare(id)));
        assert_eq!(
            told()["links"],
            json!([{ "id": 2, "by": 1, "game": "", "local": null }])
        );
        assert_eq!((r.goes_back(), r.epoch), (true, 0));
        r.link(|p, id| p.change(2, None, bare(id)));
        let settings = told();
        assert_eq!(
            (
                &settings["type"],
                &settings["rollback"],
                &settings["rollbackHeld"],
                &settings["epoch"]
            ),
            (&json!("settings"), &json!(false), &json!(true), &json!(1))
        );
        assert_eq!(told()["links"].as_array().map(Vec::len), Some(2));
        // The host's choice waits, without a new epoch.
        super::settings(&mut r, OPENER, &serde_json::Map::new(), None);
        assert_eq!((told()["rollback"].as_bool(), r.epoch), (Some(false), 1));
        // Another game, or none: their consoles are gone.
        let game = r.playing.replace(playing(false));
        let told_game = r.game();
        assert_eq!(
            (&told_game["rollback"], &told_game["rollbackHeld"]),
            (&json!(true), &json!(false))
        );
        r.playing = game;
        // The host takes one away.
        r.link(|p, _| p.change(OPENER, Some(2), None));
        assert_eq!((told()["rollback"].as_bool(), r.epoch), (Some(true), 2));
        assert_eq!(told()["links"][0]["by"], 2);
    }

    /// Only a Game Boy Advance sends its games to one without a cartridge, and
    /// has more than one linked.
    #[test]
    fn advances() {
        let lib = crate::library::Library::default();
        let mut p = playing(true);
        for (console, may) in [("gba", true), ("gbc", false)] {
            p.local = Some(json!({ "console": console }));
            assert_eq!(p.is_advance(&lib), may);
            p.change(1, None, Some((1, String::new(), None)));
            // (Another instead of their own.)
            assert!(!p.is_full(&lib, 1));
            assert_eq!(p.is_full(&lib, 2), !may);
        }
        assert!(!playing(false).is_advance(&lib));
    }

    #[test]
    fn local_identities() {
        let good = json!({ "console": "ps2", "title": "SingStar", "serial": "SCES-52004", "size": 4_674_977_792u64, "hash": HASH, "extra": "dropped" });
        let (console, id) = local_identity(&good, HASH).unwrap();
        assert_eq!(console, Console::Ps2);
        assert_eq!(id["title"], "SingStar");
        assert!(id.get("extra").is_none(), "only the known fields are relayed");
        assert!(
            local_identity(&good, "another").is_none(),
            "the game is the disc's hash"
        );
        let bad = |change: Value| {
            let mut v = good.clone();
            v.as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
            local_identity(&v, HASH).is_none()
        };
        assert!(bad(json!({ "console": "psp" })));
        assert!(bad(json!({ "hash": "not hex" })));
        assert!(bad(json!({ "size": "big" })));
        assert!(bad(json!({ "title": "x".repeat(200) })));
        assert!(bad(json!({ "title": "a\u{7}b" })));
        assert!(bad(json!({ "pad": "y".repeat(MAX_LOCAL) })));
    }

    fn bios(id: &str, console: Console, variant: Option<&'static str>) -> crate::library::Bios {
        crate::library::Bios {
            id: id.to_owned(),
            console: console.into(),
            path: std::path::PathBuf::new(),
            entry: None,
            file: String::new(),
            sha1: String::new(),
            version: None,
            date: None,
            region: "".into(),
            variant: variant.map(Into::into),
            commit: None,
        }
    }

    /// A local disc plays with a library BIOS of its console, or the
    /// members' own; open-source ones are told apart (visitors' hosts may
    /// load those only).
    #[test]
    fn loadable_local_discs() {
        let lib = crate::library::Library {
            bios: vec![
                bios("open1", Console::Ps1, Some("OpenBIOS")),
                bios("scph", Console::Ps1, None),
                bios("ps2", Console::Ps2, None),
                crate::library::Bios {
                    console: Platform::Gba,
                    ..bios("advance", Console::Ps1, None)
                },
                crate::library::Bios {
                    console: Platform::Gbc,
                    ..bios("color", Console::Ps1, None)
                },
            ],
            ..Default::default()
        };
        let request = |bios: &str| LoadRequest {
            game: HASH.to_owned(),
            bios: bios.to_owned(),
            local: Some(json!({ "console": "ps1", "size": 1, "hash": HASH })),
        };
        let local = |bios: &str| match loadable(&lib, &request(bios)) {
            Ok(Loadable::Local {
                open_bios,
                library_bios,
                ..
            }) => Some((open_bios, library_bios)),
            _ => None,
        };
        assert_eq!(local("open1"), Some((true, true)));
        assert_eq!(local("scph"), Some((false, true)));
        assert_eq!(local(&format!("local:{HASH}")), Some((false, false)));
        assert_eq!(local("ps2"), None, "a BIOS of another console");
        assert_eq!(local("local:abc"), None);
        assert_eq!(local("nothing"), None);
        // Not local: the library's game, which is not there.
        let library = LoadRequest {
            game: "game".to_owned(),
            bios: "scph".to_owned(),
            local: None,
        };
        assert!(loadable(&lib, &library).is_err());
        // A cartridge, by its checksum and size, without a BIOS, but for the
        // Game Boy Advance's.
        let of = |console: &str, hash: &str, bios: &str| {
            let request = LoadRequest {
                game: hash.to_owned(),
                bios: bios.to_owned(),
                local: Some(json!({ "console": console, "size": 32768, "hash": hash })),
            };
            loadable(&lib, &request).is_ok()
        };
        let cartridge = |hash: &str, bios: &str| of("gbc", hash, bios);
        assert!(!cartridge("rom-0123abcd-8000", "color"));
        assert!(of("gba", "rom-0123abcd-8000", ""));
        assert!(of("gba", "rom-0123abcd-8000", "advance"));
        assert!(!of("gba", "rom-0123abcd-8000", "color"));
        assert!(!of("gba", "rom-0123abcd-8000", &format!("local:{HASH}")));
        assert!(cartridge("rom-0123abcd-8000", ""));
        assert!(!cartridge("rom-0123abcd-8000", "scph"));
        assert!(!cartridge(HASH, ""));
    }

    #[test]
    fn names() {
        assert_eq!(clean_name("  Ann\u{7}ie  "), "Annie");
        assert_eq!(clean_name(""), "Player");
        assert_eq!(clean_name(&"x".repeat(40)).len(), MAX_NAME);
    }
}
