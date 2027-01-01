//! How well games and rooms run, recorded while an administrator has it on
//! (`Settings::diagnostics`), to find out afterwards what went wrong on
//! computers and networks far away: how direct connections were tried and
//! why they failed, speed, stalls, members drifting apart, browsers,
//! errors, and what players report. (`activity` says who did what.)
//!
//! A session is a room (its members side by side), a game played alone, or
//! a connection test. Browsers send their events with a key the server
//! gave them, each saying how long ago it happened: the server's clock
//! dates them all. The server adds what it sees itself of rooms.
//!
//! Every event goes to two places: the database, for 14 days (the
//! administration's Diagnostics tab), and the server's log, one line each,
//! the message "diagnostics", the target `texel::diagnostics` and the
//! session's id in `session`; `data` is JSON.
//!
//! Never recorded: chat, passwords, logins. `scrub` removes what looks like
//! one from what browsers send, and shortens the addresses in it.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::Row as _;
use tokio::sync::mpsc;

use crate::auth::{Admin, Viewer};
use crate::db::Db;
use crate::limits::Client;
use crate::state::AppState;

/// How long sessions are kept.
const KEEP: Duration = Duration::from_secs(14 * 86_400);
/// A key nothing was sent with for this long is forgotten.
const KEY_IDLE: Duration = Duration::from_secs(86_400);
/// Keys at once, at most.
const MAX_KEYS: usize = 5000;
/// Events of one browser in a session, at most (one every 15 s, and what
/// happens: a day's).
const MAX_EVENTS: u32 = 6000;
/// Events sent at once.
const MAX_BATCH: usize = 200;
/// An event's data, as JSON.
const MAX_DATA: usize = 4096;
/// A text in it, in characters.
const MAX_TEXT: usize = 1000;
/// Events waiting for the database: past it, they are only logged.
const QUEUE: usize = 4096;
/// Events given for one session.
const MAX_SHOWN: u32 = 20_000;
/// The kinds that say something went wrong, counted in the list.
const PROBLEMS: &str =
    "'error', 'report', 'direct-failed', 'direct-lost', 'datagrams-failed', 'desync', 'room-lost', 'test-failed'";

/// What is recorded: a browser's place in a session, from its key.
struct Side {
    session: String,
    room: Option<String>,
    member: u8,
    name: String,
    events: u32,
    seen: Instant,
}

/// For the database, in order.
enum Write {
    Session {
        id: String,
        at: u64,
        kind: &'static str,
        room: Option<String>,
    },
    Side {
        session: String,
        member: u8,
        user: Option<u64>,
        name: String,
        address: Option<String>,
        at: u64,
    },
    Event {
        session: String,
        member: Option<u8>,
        at: u64,
        kind: String,
        data: String,
    },
    Subject {
        session: String,
        title: String,
    },
}

/// Who takes part in a session.
pub struct Who<'a> {
    pub member: u8,
    pub user: Option<u64>,
    pub name: &'a str,
    pub address: Option<IpAddr>,
}

pub struct Diagnostics {
    on: AtomicBool,
    sides: Mutex<HashMap<String, Side>>,
    tx: mpsc::Sender<Write>,
    rx: Mutex<Option<mpsc::Receiver<Write>>>,
}

fn random_hex<const N: usize>() -> String {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).expect("the OS random number generator");
    hex::encode(bytes)
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

impl Diagnostics {
    pub fn new(on: bool) -> Self {
        let (tx, rx) = mpsc::channel(QUEUE);
        Self {
            on: AtomicBool::new(on),
            sides: Mutex::default(),
            tx,
            rx: Mutex::new(Some(rx)),
        }
    }

    pub fn on(&self) -> bool {
        self.on.load(Ordering::Relaxed)
    }

    /// The administrators' setting changed. Off: nothing more is recorded,
    /// sessions under way included.
    pub fn set(&self, on: bool) {
        self.on.store(on, Ordering::Relaxed);
    }

    fn sides(&self) -> MutexGuard<'_, HashMap<String, Side>> {
        self.sides.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn write(&self, w: Write) {
        if self.tx.try_send(w).is_err() {
            tracing::warn!("diagnostics: the database is behind, an entry is only logged");
        }
    }

    /// A new session, when recording: its id.
    pub fn session(&self, kind: &'static str, room: Option<&str>) -> Option<String> {
        if !self.on() {
            return None;
        }
        let id = random_hex::<8>();
        self.write(Write::Session {
            id: id.clone(),
            at: now_ms(),
            kind,
            room: room.map(str::to_owned),
        });
        Some(id)
    }

    /// Someone takes part in a session: the key their browser sends its
    /// events with.
    pub fn join(&self, session: &str, room: Option<&str>, who: &Who<'_>) -> Option<String> {
        if !self.on() {
            return None;
        }
        let key = random_hex::<16>();
        {
            let mut sides = self.sides();
            if sides.len() >= MAX_KEYS {
                sides.retain(|_, s| s.seen.elapsed() < KEY_IDLE);
                if sides.len() >= MAX_KEYS {
                    return None;
                }
            }
            sides.insert(
                key.clone(),
                Side {
                    session: session.to_owned(),
                    room: room.map(str::to_owned),
                    member: who.member,
                    name: who.name.to_owned(),
                    events: 0,
                    seen: Instant::now(),
                },
            );
        }
        let address = who.address.map(shorten);
        self.write(Write::Side {
            session: session.to_owned(),
            member: who.member,
            user: who.user,
            name: who.name.to_owned(),
            address: address.clone(),
            at: now_ms(),
        });
        self.event(
            session,
            room,
            Some((who.member, who.name)),
            now_ms(),
            "joined",
            json!({ "address": address, "account": who.user.is_some() }),
        );
        Some(key)
    }

    /// What the server saw of a room.
    pub fn room_event(&self, session: Option<&str>, room: &str, member: Option<(u8, &str)>, kind: &str, data: Value) {
        if let Some(session) = session.filter(|_| self.on()) {
            self.event(session, Some(room), member, now_ms(), kind, data);
        }
    }

    /// Logs an event, and queues it for the database.
    fn event(
        &self,
        session: &str,
        room: Option<&str>,
        member: Option<(u8, &str)>,
        at: u64,
        kind: &str,
        mut data: Value,
    ) {
        scrub(&mut data);
        if kind == "game-start"
            && let Some(title) = data.get("title").and_then(Value::as_str)
        {
            self.write(Write::Subject {
                session: session.to_owned(),
                title: title.chars().take(255).collect(),
            });
        }
        let mut data = data.to_string();
        if data.len() > MAX_DATA {
            let start: String = data.chars().take(MAX_DATA / 8).collect();
            data = json!({ "cut": start }).to_string();
        }
        tracing::info!(
            target: "texel::diagnostics",
            session,
            room = room.unwrap_or_default(),
            member = member.map_or(-1, |(id, _)| i64::from(id)),
            player = member.map_or("", |(_, name)| name),
            at,
            kind,
            data,
            "diagnostics"
        );
        self.write(Write::Event {
            session: session.to_owned(),
            member: member.map(|(id, _)| id),
            at,
            kind: kind.to_owned(),
            data,
        });
    }

    /// A browser's events: false when its key is not known (any more).
    fn received(&self, key: &str, events: Vec<Sent>) -> bool {
        let (session, room, member, name, left) = {
            let mut sides = self.sides();
            let Some(side) = sides.get_mut(key) else { return false };
            let left = MAX_EVENTS.saturating_sub(side.events);
            side.events = side.events.saturating_add(events.len() as u32);
            side.seen = Instant::now();
            (
                side.session.clone(),
                side.room.clone(),
                side.member,
                side.name.clone(),
                left as usize,
            )
        };
        let now = now_ms();
        for e in events.into_iter().take(left.min(MAX_BATCH)) {
            if !valid_kind(&e.kind) {
                continue;
            }
            // Not from before a day ago: a clock that jumped.
            let at = now - e.ago.min(86_400_000).min(now);
            self.event(&session, room.as_deref(), Some((member, &name)), at, &e.kind, e.data);
        }
        true
    }
}

fn valid_kind(kind: &str) -> bool {
    (1..=32).contains(&kind.len()) && kind.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
}

/// Writes what is queued to the database, for as long as the server runs.
pub async fn run(state: Arc<AppState>) {
    let rx = state
        .diagnostics
        .rx
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    let Some(mut rx) = rx else { return };
    while let Some(w) = rx.recv().await {
        if let Err(e) = write(&state.db, w).await {
            tracing::warn!(error = %e, "recording diagnostics failed");
        }
    }
}

async fn write(db: &Db, w: Write) -> sqlx::Result<()> {
    let query = match w {
        Write::Session { id, at, kind, room } => {
            sqlx::query("INSERT INTO diag_sessions (id, started_ms, kind, room) VALUES (?, ?, ?, ?)")
                .bind(id)
                .bind(at)
                .bind(kind)
                .bind(room)
        }
        Write::Side {
            session,
            member,
            user,
            name,
            address,
            at,
        } => sqlx::query(
            "INSERT INTO diag_sides (session_id, member, user_id, name, address, joined_ms) VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(session)
        .bind(member)
        .bind(user)
        .bind(name)
        .bind(address)
        .bind(at),
        Write::Event {
            session,
            member,
            at,
            kind,
            data,
        } => sqlx::query("INSERT INTO diag_events (session_id, member, at_ms, kind, data) VALUES (?, ?, ?, ?, ?)")
            .bind(session)
            .bind(member)
            .bind(at)
            .bind(kind)
            .bind(data),
        Write::Subject { session, title } => sqlx::query("UPDATE diag_sessions SET subject = ? WHERE id = ?")
            .bind(title)
            .bind(session),
    };
    query.execute(&db.pool).await.map(|_| ())
}

impl Db {
    /// Drops the sessions older than 14 days, with their events.
    pub async fn prune_diagnostics(&self) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM diag_sessions WHERE started_ms < ?")
            .bind(now_ms().saturating_sub(KEEP.as_millis() as u64))
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

// --- What is left out -----------------------------------------------------------------------

/// An address without its end: enough to tell networks apart, not homes.
fn shorten(a: IpAddr) -> String {
    match a {
        IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
            format!("{a}.{b}.{c}.x")
        }
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => shorten(IpAddr::V4(v4)),
            None => {
                let s = v6.segments();
                format!("{:x}:{:x}:{:x}::x", s[0], s[1], s[2])
            }
        },
    }
}

/// Fields that hold logins, whatever they hold.
const LOGIN_FIELDS: [&str; 6] = ["password", "credential", "token", "cookie", "secret", "username"];

/// Removes logins from an event's data, shortens the addresses in its
/// texts, and the texts themselves.
fn scrub(v: &mut Value) {
    match v {
        Value::String(s) => *s = scrub_text(s),
        Value::Array(a) => a.iter_mut().for_each(scrub),
        Value::Object(o) => {
            o.retain(|k, _| {
                let k = k.to_ascii_lowercase();
                !LOGIN_FIELDS.iter().any(|f| k.contains(f))
            });
            o.values_mut().for_each(scrub);
        }
        _ => {}
    }
}

fn scrub_text(s: &str) -> String {
    let s: String = s.chars().filter(|c| *c != '\0').take(MAX_TEXT).collect();
    let s = without_logins(&s);
    let mut out = String::with_capacity(s.len());
    let mut rest = s.as_str();
    let part = |c: char| c.is_ascii_hexdigit() || c == '.' || c == ':';
    while let Some(start) = rest.find(part) {
        let (before, from) = rest.split_at(start);
        out.push_str(before);
        let end = from.find(|c| !part(c)).unwrap_or(from.len());
        let (word, after) = from.split_at(end);
        // "Chrome/142.0.0.0" is a version ("//192.0.2.1" is not).
        let version = out.ends_with('/') && !out.ends_with("//");
        let bare = word.trim_end_matches(['.', ':']);
        let short = if version {
            None
        } else {
            bare.parse::<IpAddr>()
                .map(shorten)
                .or_else(|_| {
                    bare.parse::<SocketAddr>()
                        .map(|a| format!("{}:{}", shorten(a.ip()), a.port()))
                })
                .ok()
        };
        match short {
            Some(short) => {
                out.push_str(&short);
                out.push_str(&word[bare.len()..]);
            }
            None => out.push_str(word),
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

/// A text (an address, an error) without the values of `token=` and the
/// like.
fn without_logins(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    loop {
        // ASCII only is lowered: the same length.
        let lower = rest.to_ascii_lowercase();
        let found = LOGIN_FIELDS
            .iter()
            .filter_map(|f| lower.find(&format!("{f}=")).map(|at| at + f.len() + 1))
            .min();
        let Some(at) = found else { break };
        out.push_str(&rest[..at]);
        out.push('…');
        let end = rest[at..]
            .find(|c: char| c == '&' || c == '"' || c == '\'' || c == ')' || c.is_whitespace())
            .map_or(rest.len(), |e| at + e);
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

// --- Browsers -------------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct Start {
    /// "game" or "test" (a room's session starts with the room).
    kind: String,
}

/// A game played alone, or a connection test, starts: its key, or 204 when
/// nothing is recorded.
pub async fn start(
    State(state): State<Arc<AppState>>,
    viewer: Viewer,
    Client(client): Client,
    Json(start): Json<Start>,
) -> Response {
    if !state.diagnostics.on() {
        return StatusCode::NO_CONTENT.into_response();
    }
    if viewer.user.is_none() && !(state.settings.read().await.visitors && state.visitor_limits.requests.allow(client)) {
        return StatusCode::NO_CONTENT.into_response();
    }
    let kind = match start.kind.as_str() {
        "game" => "game",
        "test" => "test",
        _ => return (StatusCode::BAD_REQUEST, "a game or a test").into_response(),
    };
    let who = Who {
        member: 0,
        user: viewer.user.as_ref().map(|u| u.id),
        name: viewer.user.as_ref().map_or("Visitor", |u| &u.name),
        address: client,
    };
    let key = state
        .diagnostics
        .session(kind, None)
        .and_then(|session| Some((state.diagnostics.join(&session, None, &who)?, session)));
    match key {
        Some((key, session)) => no_store(Json(json!({ "key": key, "session": session })).into_response()),
        None => StatusCode::NO_CONTENT.into_response(),
    }
}

#[derive(Deserialize)]
pub struct Sent {
    kind: String,
    /// Milliseconds since it happened.
    #[serde(default)]
    ago: u64,
    #[serde(default)]
    data: Value,
}

#[derive(Deserialize)]
pub struct Events {
    key: String,
    events: Vec<Sent>,
}

/// A browser's events. 410: not recorded any more, the page stops.
pub async fn events(State(state): State<Arc<AppState>>, Json(sent): Json<Events>) -> Response {
    if state.diagnostics.on() && state.diagnostics.received(&sent.key, sent.events) {
        StatusCode::NO_CONTENT.into_response()
    } else {
        StatusCode::GONE.into_response()
    }
}

// --- Administrators -------------------------------------------------------------------------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionJson {
    pub id: String,
    /// Unix milliseconds.
    pub started: u64,
    /// Its last event.
    pub ended: Option<u64>,
    pub kind: String,
    room: Option<String>,
    pub subject: Option<String>,
    pub players: Vec<String>,
    pub problems: i64,
    pub reports: i64,
}

#[derive(Deserialize)]
pub struct ListQuery {
    /// Started before (the next page).
    before: Option<u64>,
    limit: Option<u32>,
}

/// The latest sessions, newest first.
pub async fn list(State(state): State<Arc<AppState>>, _: Admin, Query(q): Query<ListQuery>) -> Response {
    match sessions(&state.db, q.before, q.limit.unwrap_or(50).clamp(1, 200), false).await {
        Ok(out) => no_store(Json(out).into_response()),
        Err(e) => failed(&e),
    }
}

/// The sessions started before a time, newest first (`problems`: those
/// where something went wrong).
pub async fn sessions(db: &Db, before: Option<u64>, limit: u32, problems: bool) -> sqlx::Result<Vec<SessionJson>> {
    let sql = format!(
        "SELECT s.id, s.started_ms, s.kind, s.room, s.subject, \
         (SELECT MAX(e.at_ms) FROM diag_events e WHERE e.session_id = s.id) AS ended, \
         (SELECT GROUP_CONCAT(d.name ORDER BY d.member SEPARATOR '\\n') FROM diag_sides d WHERE d.session_id = s.id) AS players, \
         (SELECT COUNT(*) FROM diag_events e WHERE e.session_id = s.id AND e.kind IN ({PROBLEMS})) AS problems, \
         (SELECT COUNT(*) FROM diag_events e WHERE e.session_id = s.id AND e.kind = 'report') AS reports \
         FROM diag_sessions s WHERE (? IS NULL OR s.started_ms < ?) AND (NOT ? OR EXISTS \
         (SELECT 1 FROM diag_events e WHERE e.session_id = s.id AND e.kind IN ({PROBLEMS}))) \
         ORDER BY s.started_ms DESC LIMIT ?"
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(before)
        .bind(before)
        .bind(problems)
        .bind(limit)
        .fetch_all(&db.pool)
        .await?
        .iter()
        .map(session_json)
        .collect()
}

/// Something that went wrong, in any session.
pub struct Problem {
    pub session: String,
    pub subject: Option<String>,
    pub member: Option<u8>,
    /// Everyone in the session.
    pub names: Vec<(u8, String)>,
    /// Unix milliseconds.
    pub at: u64,
    pub kind: String,
    pub data: Value,
}

/// What went wrong since a time, newest first.
pub async fn problems(db: &Db, since: u64, limit: u32) -> sqlx::Result<Vec<Problem>> {
    let sql = format!(
        "SELECT e.session_id, s.subject, e.member, e.at_ms, e.kind, e.data, \
         (SELECT GROUP_CONCAT(CONCAT(d.member, ' ', d.name) SEPARATOR '\\n') FROM diag_sides d \
         WHERE d.session_id = e.session_id) AS names \
         FROM diag_events e JOIN diag_sessions s ON s.id = e.session_id \
         WHERE e.kind IN ({PROBLEMS}) AND e.at_ms >= ? ORDER BY e.at_ms DESC, e.id DESC LIMIT ?"
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(since)
        .bind(limit)
        .fetch_all(&db.pool)
        .await?
        .iter()
        .map(|r| {
            let names: Option<String> = r.try_get("names")?;
            let name = |l: &str| {
                l.split_once(' ')
                    .and_then(|(m, n)| Some((m.parse().ok()?, n.to_owned())))
            };
            Ok(Problem {
                session: r.try_get("session_id")?,
                subject: r.try_get("subject")?,
                member: r.try_get("member")?,
                names: names.unwrap_or_default().split('\n').filter_map(name).collect(),
                at: r.try_get("at_ms")?,
                kind: r.try_get("kind")?,
                data: serde_json::from_str(&r.try_get::<String, _>("data")?).unwrap_or(Value::Null),
            })
        })
        .collect()
}

fn session_json(r: &sqlx::mysql::MySqlRow) -> sqlx::Result<SessionJson> {
    let players: Option<String> = r.try_get("players")?;
    Ok(SessionJson {
        id: r.try_get("id")?,
        started: r.try_get("started_ms")?,
        ended: r.try_get("ended")?,
        kind: r.try_get("kind")?,
        room: r.try_get("room")?,
        subject: r.try_get("subject")?,
        players: players.map_or_else(Vec::new, |p| p.split('\n').map(str::to_owned).collect()),
        problems: r.try_get("problems")?,
        reports: r.try_get("reports")?,
    })
}

/// A session whole: who took part, and all that was recorded.
pub async fn get(State(state): State<Arc<AppState>>, _: Admin, Path(id): Path<String>) -> Response {
    match read(&state.db, &id).await {
        Ok(Some(v)) => no_store(Json(v).into_response()),
        Ok(None) => (StatusCode::NOT_FOUND, "session not found").into_response(),
        Err(e) => failed(&e),
    }
}

/// A session as JSON, if there is one of this id.
pub async fn read(db: &Db, id: &str) -> sqlx::Result<Option<Value>> {
    let Some(s) = sqlx::query("SELECT started_ms, kind, room, subject FROM diag_sessions WHERE id = ?")
        .bind(id)
        .fetch_optional(&db.pool)
        .await?
    else {
        return Ok(None);
    };
    let sides = sqlx::query("SELECT member, name, address, joined_ms, user_id IS NOT NULL AS account FROM diag_sides WHERE session_id = ? ORDER BY member")
        .bind(id)
        .fetch_all(&db.pool)
        .await?
        .iter()
        .map(|r| {
            Ok(json!({
                "member": r.try_get::<u8, _>("member")?,
                "name": r.try_get::<String, _>("name")?,
                "account": r.try_get::<i64, _>("account")? != 0,
                "address": r.try_get::<Option<String>, _>("address")?,
                "joined": r.try_get::<u64, _>("joined_ms")?,
            }))
        })
        .collect::<sqlx::Result<Vec<_>>>()?;
    let events = sqlx::query(
        "SELECT member, at_ms, kind, data FROM diag_events WHERE session_id = ? ORDER BY at_ms, id LIMIT ?",
    )
    .bind(id)
    .bind(MAX_SHOWN)
    .fetch_all(&db.pool)
    .await?
    .iter()
    .map(|r| {
        Ok(json!({
            "at": r.try_get::<u64, _>("at_ms")?,
            "member": r.try_get::<Option<u8>, _>("member")?,
            "kind": r.try_get::<String, _>("kind")?,
            "data": serde_json::from_str::<Value>(&r.try_get::<String, _>("data")?).unwrap_or(Value::Null),
        }))
    })
    .collect::<sqlx::Result<Vec<_>>>()?;
    Ok(Some(json!({
        "id": id,
        "started": s.try_get::<u64, _>("started_ms")?,
        "kind": s.try_get::<String, _>("kind")?,
        "room": s.try_get::<Option<String>, _>("room")?,
        "subject": s.try_get::<Option<String>, _>("subject")?,
        "sides": sides,
        "events": events,
    })))
}

fn failed(e: &sqlx::Error) -> Response {
    tracing::error!(error = %e, "reading diagnostics failed");
    (StatusCode::INTERNAL_SERVER_ERROR, "reading diagnostics failed").into_response()
}

fn no_store(mut resp: Response) -> Response {
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_shortened() {
        for (from, to) in [
            ("from 203.0.113.77, twice", "from 203.0.113.x, twice"),
            ("203.0.113.77:3478.", "203.0.113.x:3478."),
            ("udp://203.0.113.77/", "udp://203.0.113.x/"),
            ("[2001:db8:1:2:3::4]:443", "[2001:db8:1::x]:443"),
            ("::ffff:203.0.113.77", "203.0.113.x"),
            ("Chrome/142.0.0.0 Safari/537.36", "Chrome/142.0.0.0 Safari/537.36"),
            ("at 12:30:45, fade.", "at 12:30:45, fade."),
            ("é 10.0.0.1 é", "é 10.0.0.x é"),
        ] {
            assert_eq!(scrub_text(from), to);
        }
    }

    #[test]
    fn logins_are_left_out() {
        let mut v = json!({
            "url": "https://t.example/netplay/datagrams?Token=abcdef&x=1",
            "ice": [{ "urls": "turn:t.example", "username": "1:me", "credential": "zzz" }],
            "text": "token=one token=two",
        });
        scrub(&mut v);
        assert_eq!(
            v,
            json!({
                "url": "https://t.example/netplay/datagrams?Token=…&x=1",
                "ice": [{ "urls": "turn:t.example" }],
                "text": "token=… token=…",
            })
        );
    }

    #[test]
    fn recorded_only_when_on_and_with_a_key() {
        let who = Who {
            member: 1,
            user: None,
            name: "P",
            address: Some("203.0.113.7".parse().unwrap()),
        };
        let sent = |kind: &str| Sent {
            kind: kind.into(),
            ago: 1000,
            data: json!({ "from": "203.0.113.7" }),
        };
        let d = Diagnostics::new(false);
        assert!(d.session("room", Some("ABCDEF")).is_none());
        d.set(true);
        let mut rx = d.rx.lock().unwrap().take().unwrap();
        let session = d.session("room", Some("ABCDEF")).unwrap();
        let key = d.join(&session, Some("ABCDEF"), &who).unwrap();
        assert!(!d.received("nonsense", vec![sent("page")]));
        // An unknown sort of kind is dropped.
        assert!(d.received(&key, vec![sent("page"), sent("Bad kind")]));
        let mut events = Vec::new();
        while let Ok(w) = rx.try_recv() {
            match w {
                Write::Side { address, .. } => assert_eq!(address.as_deref(), Some("203.0.113.x")),
                Write::Event { kind, data, .. } => events.push((kind, data)),
                _ => {}
            }
        }
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].0, "joined");
        assert_eq!(events[1], ("page".into(), r#"{"from":"203.0.113.x"}"#.into()));
        // A page past its allowance: accepted, and dropped.
        d.sides().get_mut(&key).unwrap().events = MAX_EVENTS;
        assert!(d.received(&key, vec![sent("page")]));
        assert!(rx.try_recv().is_err());
        // Turned off: rooms under way stop being recorded.
        d.set(false);
        d.room_event(Some(&session), "ABCDEF", None, "left", Value::Null);
        assert!(rx.try_recv().is_err());
    }
}
