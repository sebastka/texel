//! Netplay rooms' voice chat, through a LiveKit server: it forwards each
//! member's microphone to the others (one stream up, whatever the room's
//! size). Texel holds an API key of LiveKit's: it creates a LiveKit room per
//! netplay room (`texel-<code>`, rooms are not created on joining), gives
//! each member who joins the voice chat an access token for it (a JWT
//! signed with the key's secret: their microphone only, no data, no
//! video), and removes members who leave, and the room when it closes or
//! its host turns voice off.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine;
use serde_json::{Value, json};

/// How long an access token lets its member connect (LiveKit refreshes it
/// for members connected).
const TOKEN_TTL: Duration = Duration::from_secs(3600);
/// How long LiveKit keeps a room nobody is in.
const EMPTY_TIMEOUT_SECS: u64 = 600;

pub struct Voice {
    /// Where pages connect (`wss://`).
    url: String,
    /// Its room service (`https://`, the same server).
    api: String,
    key: String,
    secret: String,
    http: reqwest::Client,
}

/// A netplay room's LiveKit room.
pub fn room_name(code: &str) -> String {
    format!("texel-{code}")
}

/// A member's identity in its LiveKit room.
pub fn identity(id: u8) -> String {
    format!("m{id}")
}

impl Voice {
    /// None without a URL, a key and its secret.
    pub fn new(
        url: Option<String>,
        key: Option<String>,
        secret: Option<String>,
        http: reqwest::Client,
    ) -> Option<Self> {
        let (url, key, secret) = (url?, key?, secret?);
        let url = url.trim_end_matches('/').to_owned();
        let api = if let Some(rest) = url.strip_prefix("wss://") {
            format!("https://{rest}")
        } else if let Some(rest) = url.strip_prefix("ws://") {
            format!("http://{rest}")
        } else {
            url.clone()
        };
        Some(Self {
            url,
            api,
            key,
            secret,
            http,
        })
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    /// Its origins, for the page's Content-Security-Policy: its WebSocket's
    /// and its HTTP API's (the client checks a refused connection there).
    pub fn origins(&self) -> Vec<String> {
        let origin = |u: &str| {
            let (scheme, rest) = u.split_once("://").unwrap_or(("", u));
            format!("{scheme}://{}", rest.split('/').next().unwrap_or(rest))
        };
        vec![origin(&self.url), origin(&self.api)]
    }

    /// An access token with `video` grants, for `identity` (`name` shown).
    fn token(&self, identity: &str, name: &str, video: Value) -> String {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let claims = json!({
            "iss": self.key,
            "sub": identity,
            "name": name,
            "nbf": now.saturating_sub(10),
            "exp": now + TOKEN_TTL.as_secs(),
            "video": video,
        });
        sign(&self.secret, &claims)
    }

    /// A member's token for room `code`'s voice chat: its microphone only.
    pub fn member_token(&self, code: &str, id: u8, name: &str) -> String {
        let video = json!({
            "room": room_name(code),
            "roomJoin": true,
            "canPublish": true,
            "canSubscribe": true,
            "canPublishData": false,
            "canPublishSources": ["microphone"],
            "canUpdateOwnMetadata": false,
        });
        self.token(&identity(id), name, video)
    }

    /// Calls the room service's `method`.
    async fn call(&self, method: &str, video: Value, body: Value) -> anyhow::Result<()> {
        let token = self.token("texel", "Texel", video);
        let response = self
            .http
            .post(format!("{}/twirp/livekit.RoomService/{method}", self.api))
            .bearer_auth(token)
            .json(&body)
            .timeout(Duration::from_secs(10))
            .send()
            .await?;
        let status = response.status();
        if !status.is_success() {
            let text = response.text().await.unwrap_or_default();
            anyhow::bail!(
                "LiveKit's {method}: {status} {}",
                text.chars().take(200).collect::<String>()
            );
        }
        Ok(())
    }

    /// Creates room `code`'s LiveKit room (there already: kept as it is).
    pub async fn create_room(&self, code: &str) -> anyhow::Result<()> {
        let body = json!({
            "name": room_name(code),
            "empty_timeout": EMPTY_TIMEOUT_SECS,
            "max_participants": crate::netplay::MAX_MEMBERS,
        });
        self.call("CreateRoom", json!({ "roomCreate": true }), body).await
    }

    /// Closes room `code`'s LiveKit room, everyone in it disconnected.
    pub async fn delete_room(&self, code: &str) -> anyhow::Result<()> {
        let body = json!({ "room": room_name(code) });
        self.call("DeleteRoom", json!({ "roomCreate": true }), body).await
    }

    /// Disconnects member `id` from room `code`'s voice chat.
    pub async fn remove(&self, code: &str, id: u8) -> anyhow::Result<()> {
        let room = room_name(code);
        let body = json!({ "room": room, "identity": identity(id) });
        self.call("RemoveParticipant", json!({ "roomAdmin": true, "room": room }), body)
            .await
    }
}

/// An HS256 JWT of `claims`.
fn sign(secret: &str, claims: &Value) -> String {
    use aws_lc_rs::hmac;
    let b64 = |b: &[u8]| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b);
    let header = b64(br#"{"alg":"HS256","typ":"JWT"}"#);
    let body = b64(claims.to_string().as_bytes());
    let message = format!("{header}.{body}");
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    let tag = hmac::sign(&key, message.as_bytes());
    format!("{message}.{}", b64(tag.as_ref()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jwt() {
        // Python's hmac and base64, on the same input.
        let token = sign("secret-of-at-least-32-characters!", &json!({ "sub": "m1" }));
        assert_eq!(
            token,
            "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiJtMSJ9.zu3JgRuSujzyYMtxv13Do7EL6-Dx1nnG9qm36Ru6TtQ"
        );
    }

    #[test]
    fn member_token() {
        // As main does (reqwest is built without one).
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let http = reqwest::Client::new();
        assert!(Voice::new(Some("wss://lk".into()), Some("k".into()), None, http.clone()).is_none());
        let v = Voice::new(
            Some("wss://lk.example:7443/".into()),
            Some("texel".into()),
            Some("s".into()),
            http,
        )
        .unwrap();
        assert_eq!(
            (v.url(), v.api.as_str()),
            ("wss://lk.example:7443", "https://lk.example:7443")
        );
        assert_eq!(v.origins(), ["wss://lk.example:7443", "https://lk.example:7443"]);
        let token = v.member_token("ABCDEF", 2, "Ann");
        let claims: Value = serde_json::from_slice(
            &base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(token.split('.').nth(1).unwrap())
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            (claims["iss"].as_str(), claims["sub"].as_str()),
            (Some("texel"), Some("m2"))
        );
        assert_eq!(claims["video"]["room"], "texel-ABCDEF");
        assert_eq!(claims["video"]["canPublishSources"], json!(["microphone"]));
        assert_eq!(claims["video"]["canPublishData"], false);
        assert!(claims["video"].get("roomAdmin").is_none());
    }
}
