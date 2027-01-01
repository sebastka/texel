//! What users do, for administrators: sign-ins, games started, netplay
//! rooms, changes to memory cards (theirs, or an administrator's to
//! someone else's). Recorded as it happens, never failing what it records
//! (a write that fails is logged), and kept a year.
//!
//! Not recorded: what the emulator writes to cards as games save, save
//! states, browsing.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use sqlx::Row;

use crate::auth::{Admin, CurrentUser};
use crate::db::Db;
use crate::state::AppState;

/// How long entries are kept.
const KEEP_DAYS: u32 = 365;
/// Entries per page, at most.
const MAX_PAGE: u32 = 500;

/// What happened.
#[derive(Clone, Copy, Debug)]
pub enum Kind {
    /// With a password (`detail`: "password"), the provider ("oidc"), or
    /// on registering ("registered").
    SignedIn,
    /// A game started (`game_id`, `subject`: its title).
    Played,
    OpenedRoom,
    /// `detail`: the room's code.
    JoinedRoom,
    /// Cards: `subject` the card's name.
    CardCreated,
    /// `detail`: the new name.
    CardRenamed,
    CardDeleted,
    /// An image file put in its place.
    CardReplaced,
    /// Saves: `detail` the save's title (and, copied or moved, the card it
    /// went to).
    SaveDeleted,
    SaveCopied,
    SaveMoved,
    /// What a game keeps in its cartridge (`game_id`, `subject`: its
    /// title): a file put in its place.
    CartridgeReplaced,
    CartridgeDeleted,
}

impl Kind {
    fn key(self) -> &'static str {
        match self {
            Self::SignedIn => "signed-in",
            Self::Played => "played",
            Self::OpenedRoom => "opened-room",
            Self::JoinedRoom => "joined-room",
            Self::CardCreated => "card-created",
            Self::CardRenamed => "card-renamed",
            Self::CardDeleted => "card-deleted",
            Self::CardReplaced => "card-replaced",
            Self::SaveDeleted => "save-deleted",
            Self::SaveCopied => "save-copied",
            Self::SaveMoved => "save-moved",
            Self::CartridgeReplaced => "cartridge-replaced",
            Self::CartridgeDeleted => "cartridge-deleted",
        }
    }
}

/// An entry to record.
#[derive(Default)]
pub struct Entry<'a> {
    pub game_id: Option<&'a str>,
    pub subject: Option<&'a str>,
    pub detail: Option<&'a str>,
    /// Whose card it was, when not the user's.
    pub owner: Option<u64>,
}

/// Records what a user did (a failure is only logged).
pub async fn record(db: &Db, user: u64, kind: Kind, e: Entry<'_>) {
    let cut = |s: Option<&str>| s.map(|s| s.chars().take(255).collect::<String>());
    let r = sqlx::query(
        "INSERT INTO activity (user_id, kind, game_id, subject, detail, owner_id) VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(user)
    .bind(kind.key())
    .bind(e.game_id)
    .bind(cut(e.subject))
    .bind(cut(e.detail))
    .bind(e.owner.filter(|&o| o != user))
    .execute(&db.pool)
    .await;
    if let Err(e) = r {
        tracing::warn!(error = %e, kind = kind.key(), "recording activity failed");
    }
}

impl Db {
    /// Drops the entries older than a year.
    pub async fn prune_activity(&self) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM activity WHERE at < CURRENT_TIMESTAMP(3) - INTERVAL ? DAY")
            .bind(KEEP_DAYS)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

/// An entry, for administrators.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryJson {
    id: u64,
    /// Unix milliseconds.
    at: u64,
    user_id: u64,
    user: String,
    kind: String,
    game_id: Option<String>,
    subject: Option<String>,
    detail: Option<String>,
    /// Whose card it was (an administrator's change), if still a user.
    owner: Option<String>,
}

#[derive(Deserialize)]
pub struct ActivityQuery {
    /// One user's.
    user: Option<u64>,
    /// Older than this entry (the next page).
    before: Option<u64>,
    limit: Option<u32>,
}

/// The latest entries (of a user, or everyone's), newest first.
pub async fn list(State(state): State<Arc<AppState>>, _: Admin, Query(q): Query<ActivityQuery>) -> Response {
    let limit = q.limit.unwrap_or(100).clamp(1, MAX_PAGE);
    let rows = sqlx::query(
        "SELECT a.id, CAST(UNIX_TIMESTAMP(a.at) * 1000 AS UNSIGNED) AS at, a.user_id, u.name AS user, a.kind, \
         a.game_id, a.subject, a.detail, o.name AS owner \
         FROM activity a JOIN users u ON u.id = a.user_id LEFT JOIN users o ON o.id = a.owner_id \
         WHERE (? IS NULL OR a.user_id = ?) AND (? IS NULL OR a.id < ?) \
         ORDER BY a.id DESC LIMIT ?",
    )
    .bind(q.user)
    .bind(q.user)
    .bind(q.before)
    .bind(q.before)
    .bind(limit)
    .fetch_all(&state.db.pool)
    .await;
    let rows = match rows {
        Ok(r) => r,
        Err(e) => return failed("listing activity", &e.into()),
    };
    let out: Result<Vec<EntryJson>, sqlx::Error> = rows
        .iter()
        .map(|r| {
            Ok(EntryJson {
                id: r.try_get("id")?,
                at: r.try_get("at")?,
                user_id: r.try_get("user_id")?,
                user: r.try_get("user")?,
                kind: r.try_get("kind")?,
                game_id: r.try_get("game_id")?,
                subject: r.try_get("subject")?,
                detail: r.try_get("detail")?,
                owner: r.try_get("owner")?,
            })
        })
        .collect();
    match out {
        Ok(out) => no_store(Json(out).into_response()),
        Err(e) => failed("listing activity", &e.into()),
    }
}

/// A game a user played: how often, and when last.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayedJson {
    user_id: u64,
    user: String,
    game_id: String,
    /// As it was last called.
    title: Option<String>,
    times: u64,
    /// Unix milliseconds.
    last: u64,
}

#[derive(Deserialize)]
pub struct PlayedQuery {
    user: Option<u64>,
}

/// The games played (by a user, or by each), the latest first.
pub async fn played(State(state): State<Arc<AppState>>, _: Admin, Query(q): Query<PlayedQuery>) -> Response {
    let rows = sqlx::query(
        "SELECT a.user_id, u.name AS user, a.game_id, \
         SUBSTRING_INDEX(GROUP_CONCAT(a.subject ORDER BY a.id DESC SEPARATOR '\\n'), '\\n', 1) AS title, \
         COUNT(*) AS times, CAST(UNIX_TIMESTAMP(MAX(a.at)) * 1000 AS UNSIGNED) AS last \
         FROM activity a JOIN users u ON u.id = a.user_id \
         WHERE a.kind = 'played' AND a.game_id IS NOT NULL AND (? IS NULL OR a.user_id = ?) \
         GROUP BY a.user_id, u.name, a.game_id ORDER BY last DESC LIMIT 500",
    )
    .bind(q.user)
    .bind(q.user)
    .fetch_all(&state.db.pool)
    .await;
    let rows = match rows {
        Ok(r) => r,
        Err(e) => return failed("listing games played", &e.into()),
    };
    let out: Result<Vec<PlayedJson>, sqlx::Error> = rows
        .iter()
        .map(|r| {
            Ok(PlayedJson {
                user_id: r.try_get("user_id")?,
                user: r.try_get("user")?,
                game_id: r.try_get("game_id")?,
                title: r.try_get("title")?,
                times: r.try_get::<i64, _>("times")?.unsigned_abs(),
                last: r.try_get("last")?,
            })
        })
        .collect();
    match out {
        Ok(out) => no_store(Json(out).into_response()),
        Err(e) => failed("listing games played", &e.into()),
    }
}

/// A game as played by everyone together.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GamePlayed {
    pub game_id: String,
    /// As it was last called.
    pub title: Option<String>,
    pub times: u64,
    pub players: u64,
    /// Unix milliseconds.
    pub last: u64,
}

impl Db {
    /// The games played in the last `days`, the latest first; not by whom.
    pub async fn games_played(&self, days: u32) -> sqlx::Result<Vec<GamePlayed>> {
        sqlx::query(
            "SELECT game_id, \
             SUBSTRING_INDEX(GROUP_CONCAT(subject ORDER BY id DESC SEPARATOR '\\n'), '\\n', 1) AS title, \
             COUNT(*) AS times, COUNT(DISTINCT user_id) AS players, \
             CAST(UNIX_TIMESTAMP(MAX(at)) * 1000 AS UNSIGNED) AS last \
             FROM activity WHERE kind = 'played' AND game_id IS NOT NULL \
             AND at > CURRENT_TIMESTAMP(3) - INTERVAL ? DAY GROUP BY game_id ORDER BY last DESC",
        )
        .bind(days)
        .fetch_all(&self.pool)
        .await?
        .iter()
        .map(|r| {
            Ok(GamePlayed {
                game_id: r.try_get("game_id")?,
                title: r.try_get("title")?,
                times: r.try_get::<i64, _>("times")?.unsigned_abs(),
                players: r.try_get::<i64, _>("players")?.unsigned_abs(),
                last: r.try_get("last")?,
            })
        })
        .collect()
    }
}

/// The page says a game started (it runs there: the server only serves its
/// files, a little at a time).
pub async fn game_started(
    State(state): State<Arc<AppState>>,
    CurrentUser(user, _): CurrentUser,
    Path(id): Path<String>,
) -> Response {
    let lib = state.library.read().await.clone();
    let Some(game) = lib.game(&id) else {
        return (StatusCode::NOT_FOUND, "game not found").into_response();
    };
    let title = state.identify(game).await.title;
    record(
        &state.db,
        user.id,
        Kind::Played,
        Entry {
            game_id: Some(&id),
            subject: Some(&title),
            ..Entry::default()
        },
    )
    .await;
    StatusCode::NO_CONTENT.into_response()
}

fn failed(what: &str, e: &anyhow::Error) -> Response {
    tracing::error!(error = %e, "{what} failed");
    (StatusCode::INTERNAL_SERVER_ERROR, format!("{what} failed")).into_response()
}

fn no_store(mut resp: Response) -> Response {
    resp.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    resp
}
