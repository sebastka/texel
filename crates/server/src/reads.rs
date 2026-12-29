//! What games read of their discs, learnt from earlier plays: which block
//! comes after which. Far from the server, a block read only once the game
//! wants it stops the game for a round trip; players' browsers and desktop
//! apps fetch the ones that will likely follow ahead of time
//! (`disc-reader.ts`, the desktop's `reads.rs`), and tell which did. Kept
//! per game and version of its files, without who played.

use std::collections::HashMap;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::http::header;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use sha2::Digest;
use sqlx::Row;

use crate::api::BLOCK;
use crate::auth::{CurrentUser, Viewer};
use crate::db::Db;
use crate::library::Game;
use crate::state::AppState;

/// A block of a disc: its file's index above `FILE_SHIFT`, its number in
/// the file below (as `disc-reader.ts` has it).
type Block = u32;
const FILE_SHIFT: u32 = 20;
/// What the first block read comes after: the disc put in.
const START: Block = u32::MAX;
/// Pairs taken at once, at most (players tell every 20 s: far fewer).
const MAX_PAIRS: usize = 2000;
/// Pairs kept of a game: past it, those seen once go. A whole DVD read in
/// order is 34,000.
const MAX_KEPT: i64 = 60_000;
/// Blocks told to come after one, at most, the most frequent.
const MAX_NEXT: usize = 8;

/// Changes with the game's files: their blocks are then others.
fn version(game: &Game) -> String {
    let mut h = sha2::Sha256::new();
    for f in &game.files {
        h.update(f.version());
        h.update(b"\n");
    }
    hex::encode(&h.finalize()[..8])
}

fn exists(game: &Game, block: Block) -> bool {
    game.files
        .get((block >> FILE_SHIFT) as usize)
        .is_some_and(|f| u64::from(block & ((1 << FILE_SHIFT) - 1)) * BLOCK < f.size)
}

#[derive(Serialize)]
struct Learnt {
    version: String,
    /// Triples: a block, one that came after it, how many times.
    next: Vec<u32>,
}

/// GET: what games read after what, for whoever may read the disc.
pub async fn get_reads(State(state): State<Arc<AppState>>, viewer: Viewer, Path(id): Path<String>) -> Response {
    if !viewer.may_read(&state, Some(&id), None) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let lib = state.library.read().await.clone();
    let Some(game) = lib.game(&id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let version = version(game);
    match state.db.disc_reads(&id, &version).await {
        Ok(rows) => (
            [(header::CACHE_CONTROL, "no-store")],
            Json(Learnt {
                version,
                next: most_frequent(rows),
            }),
        )
            .into_response(),
        Err(e) => failed(&e),
    }
}

/// Rows by block, the most frequent first, as triples: `MAX_NEXT` a block.
fn most_frequent(rows: Vec<(Block, Block, u32)>) -> Vec<u32> {
    let mut out = Vec::with_capacity(rows.len() * 3);
    let (mut last, mut n) = (None, 0);
    for (from, to, times) in rows {
        n = if last == Some(from) { n + 1 } else { 0 };
        last = Some(from);
        if n < MAX_NEXT {
            out.extend([from, to, times]);
        }
    }
    out
}

#[derive(Deserialize)]
pub struct Told {
    version: String,
    /// Pairs: a block, the one read after it.
    pairs: Vec<u32>,
}

/// POST: what a user's game read since it last told.
pub async fn add_reads(
    State(state): State<Arc<AppState>>,
    _: CurrentUser,
    Path(id): Path<String>,
    Json(told): Json<Told>,
) -> Response {
    let lib = state.library.read().await.clone();
    let Some(game) = lib.game(&id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if told.version != version(game) {
        // The files changed since: nothing to learn.
        return StatusCode::CONFLICT.into_response();
    }
    let (pairs, []) = told.pairs.as_chunks::<2>() else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    if pairs.len() > MAX_PAIRS
        || pairs
            .iter()
            .any(|&[a, b]| (a != START && !exists(game, a)) || !exists(game, b))
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let mut times: HashMap<(Block, Block), u32> = HashMap::new();
    for &[a, b] in pairs.iter().filter(|[a, b]| a != b) {
        *times.entry((a, b)).or_default() += 1;
    }
    let mut rows: Vec<_> = times.into_iter().map(|((a, b), n)| (a, b, n)).collect();
    // In the same order for everyone: members of a room tell at once.
    rows.sort_unstable();
    match state.db.add_disc_reads(&id, &told.version, &rows).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => failed(&e),
    }
}

fn failed(e: &anyhow::Error) -> Response {
    tracing::error!(error = %e, "keeping what a game reads failed");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

impl Db {
    async fn disc_reads(&self, game: &str, version: &str) -> anyhow::Result<Vec<(Block, Block, u32)>> {
        let rows = sqlx::query(
            "SELECT from_block, to_block, times FROM disc_reads WHERE game_id = ? AND version = ? \
             ORDER BY from_block, times DESC, to_block",
        )
        .bind(game)
        .bind(version)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|r| Ok((r.try_get("from_block")?, r.try_get("to_block")?, r.try_get("times")?)))
            .collect()
    }

    async fn add_disc_reads(&self, game: &str, version: &str, rows: &[(Block, Block, u32)]) -> anyhow::Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let mut q = sqlx::QueryBuilder::new("INSERT INTO disc_reads (game_id, version, from_block, to_block, times) ");
        q.push_values(rows, |mut b, &(from, to, times)| {
            b.push_bind(game)
                .push_bind(version)
                .push_bind(from)
                .push_bind(to)
                .push_bind(times);
        });
        q.push(" ON DUPLICATE KEY UPDATE times = LEAST(times + VALUES(times), 1000000)");
        q.build().execute(&self.pool).await?;
        // Of files since replaced.
        sqlx::query("DELETE FROM disc_reads WHERE game_id = ? AND version <> ?")
            .bind(game)
            .bind(version)
            .execute(&self.pool)
            .await?;
        let kept: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM disc_reads WHERE game_id = ?")
            .bind(game)
            .fetch_one(&self.pool)
            .await?;
        if kept > MAX_KEPT {
            sqlx::query("DELETE FROM disc_reads WHERE game_id = ? ORDER BY times LIMIT ?")
                .bind(game)
                .bind(kept - MAX_KEPT * 9 / 10)
                .execute(&self.pool)
                .await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_most_frequent_are_told() {
        let mut rows: Vec<_> = (0..20).map(|n| (7, 100 + n, 50 - n)).collect();
        rows.push((8, 9, 1));
        let next = most_frequent(rows);
        assert_eq!(next.len(), 3 * (MAX_NEXT + 1));
        assert_eq!(next[..3], [7, 100, 50]);
        assert_eq!(next[3 * MAX_NEXT..], [8, 9, 1]);
    }
}
