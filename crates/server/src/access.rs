//! Access tokens: what an assistant reads the server with (see `mcp`),
//! made and revoked by administrators in the administration page's
//! Settings tab. They open nothing else: not the API, not the library's
//! files. Each has a name and an end, is shown once, and is kept as a
//! hash; it stops working with its maker's account or administrator role.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use sqlx::Row;

use crate::auth::{Admin, random_token, sha};
use crate::db::Db;
use crate::state::AppState;

/// What tokens start with: told from other secrets, by people and by what
/// looks for secrets in published files.
const PREFIX: &str = "texel_";
const MAX_DAYS: u32 = 365;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TokenRow {
    id: u64,
    name: String,
    /// Unix seconds, as below.
    created_at: u64,
    created_by: String,
    expires_at: u64,
    used_at: Option<u64>,
}

impl Db {
    async fn access_tokens(&self) -> sqlx::Result<Vec<TokenRow>> {
        sqlx::query(
            "SELECT t.id, t.name, u.name AS by_name, CAST(UNIX_TIMESTAMP(t.created_at) AS UNSIGNED) AS created, \
             CAST(UNIX_TIMESTAMP(t.expires_at) AS UNSIGNED) AS expires, \
             CAST(UNIX_TIMESTAMP(t.used_at) AS UNSIGNED) AS used \
             FROM access_tokens t JOIN users u ON u.id = t.created_by ORDER BY t.id DESC",
        )
        .fetch_all(&self.pool)
        .await?
        .iter()
        .map(|r| {
            Ok(TokenRow {
                id: r.try_get("id")?,
                name: r.try_get("name")?,
                created_at: r.try_get("created")?,
                created_by: r.try_get("by_name")?,
                expires_at: r.try_get("expires")?,
                used_at: r.try_get("used")?,
            })
        })
        .collect()
    }

    /// The token's id, if it still opens; noted as used (to the minute).
    async fn use_access_token(&self, hash: &[u8]) -> sqlx::Result<Option<u64>> {
        let Some(row) = sqlx::query(
            "SELECT t.id, t.used_at IS NULL OR t.used_at < CURRENT_TIMESTAMP(3) - INTERVAL 1 MINUTE AS stale \
             FROM access_tokens t JOIN users u ON u.id = t.created_by \
             WHERE t.token_hash = ? AND t.expires_at > CURRENT_TIMESTAMP(3) AND u.role = 'admin'",
        )
        .bind(hash)
        .fetch_optional(&self.pool)
        .await?
        else {
            return Ok(None);
        };
        let id: u64 = row.try_get("id")?;
        if row.try_get::<i64, _>("stale")? != 0 {
            sqlx::query("UPDATE access_tokens SET used_at = CURRENT_TIMESTAMP(3) WHERE id = ?")
                .bind(id)
                .execute(&self.pool)
                .await?;
        }
        Ok(Some(id))
    }
}

/// The access token a request is made with (`Authorization: Bearer`): its
/// id, if it opens.
pub async fn token(state: &AppState, headers: &HeaderMap) -> sqlx::Result<Option<u64>> {
    let given = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|t| t.starts_with(PREFIX));
    match given {
        Some(t) => state.db.use_access_token(&sha(t)).await,
        None => Ok(None),
    }
}

fn failed(what: &str, e: &sqlx::Error) -> Response {
    tracing::error!(error = %e, "{what} failed");
    (StatusCode::INTERNAL_SERVER_ERROR, format!("{what} failed")).into_response()
}

pub async fn list(State(state): State<Arc<AppState>>, _: Admin) -> Response {
    match state.db.access_tokens().await {
        Ok(t) => Json(t).into_response(),
        Err(e) => failed("listing access tokens", &e),
    }
}

#[derive(Deserialize)]
pub struct New {
    name: String,
    days: u32,
}

/// A new token: shown this once.
pub async fn create(State(state): State<Arc<AppState>>, Admin(admin): Admin, Json(new): Json<New>) -> Response {
    let name: String = new.name.chars().filter(|c| !c.is_control()).take(100).collect();
    let name = name.trim();
    if name.is_empty() {
        return (StatusCode::BAD_REQUEST, "the token needs a name").into_response();
    }
    let token = format!("{PREFIX}{}", random_token());
    let made = sqlx::query(
        "INSERT INTO access_tokens (token_hash, name, created_by, expires_at) \
         VALUES (?, ?, ?, CURRENT_TIMESTAMP(3) + INTERVAL ? DAY)",
    )
    .bind(&sha(&token)[..])
    .bind(name)
    .bind(admin.id)
    .bind(new.days.clamp(1, MAX_DAYS))
    .execute(&state.db.pool)
    .await;
    match made {
        Ok(r) => {
            let id = r.last_insert_id();
            tracing::info!(by = admin.id, id, name, "access token created");
            let answer = Json(serde_json::json!({ "id": id, "token": token }));
            ([(header::CACHE_CONTROL, "no-store")], answer).into_response()
        }
        Err(e) => failed("creating an access token", &e),
    }
}

pub async fn delete(State(state): State<Arc<AppState>>, Admin(admin): Admin, Path(id): Path<u64>) -> Response {
    match sqlx::query("DELETE FROM access_tokens WHERE id = ?")
        .bind(id)
        .execute(&state.db.pool)
        .await
    {
        Ok(r) if r.rows_affected() > 0 => {
            tracing::info!(by = admin.id, id, "access token revoked");
            StatusCode::NO_CONTENT.into_response()
        }
        Ok(_) => (StatusCode::NOT_FOUND, "no such token").into_response(),
        Err(e) => failed("revoking an access token", &e),
    }
}
