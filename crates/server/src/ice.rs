//! The ICE servers netplay's pages connect directly with (WebRTC data
//! channels between members, see the frontend's peers.ts): STUN addresses,
//! and TURN relays with logins of a few hours made from the TURN server's
//! shared secret (coturn's `static-auth-secret`: the username is the
//! expiry, a colon and a name; the password, the username's HMAC-SHA1
//! under the secret, in Base64). Nothing here when neither is set up.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine;
use serde_json::{Value, json};

#[derive(Default)]
pub struct Ice {
    /// `stun:` addresses.
    stun: Vec<String>,
    /// `turn:` and `turns:` addresses, all under `secret`.
    turn: Vec<String>,
    secret: Option<String>,
    /// How long a TURN login lasts.
    ttl: Duration,
}

impl Ice {
    pub fn new(stun: Vec<String>, turn: Vec<String>, secret: Option<String>, ttl: Duration) -> Self {
        let keep = |v: Vec<String>| {
            v.into_iter()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect()
        };
        Self {
            stun: keep(stun),
            turn: keep(turn),
            secret: secret.filter(|s| !s.is_empty()),
            ttl,
        }
    }

    fn turn_set_up(&self) -> bool {
        !self.turn.is_empty() && self.secret.is_some()
    }

    /// Direct connections may be offered: there is a STUN or TURN server.
    pub fn configured(&self) -> bool {
        !self.stun.is_empty() || self.turn_set_up()
    }

    /// The servers for a page (`RTCIceServer`s), its TURN login under
    /// `who` when `relay` (STUN only otherwise).
    pub fn servers(&self, who: &str, relay: bool) -> Value {
        self.servers_for(who, relay, self.ttl)
    }

    /// The same, the login lasting `ttl`.
    pub fn servers_for(&self, who: &str, relay: bool, ttl: Duration) -> Value {
        let mut out = Vec::new();
        if !self.stun.is_empty() {
            out.push(json!({ "urls": self.stun }));
        }
        if relay && let (true, Some(secret)) = (self.turn_set_up(), &self.secret) {
            let expiry = (SystemTime::now() + ttl)
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            let (username, credential) = login(secret, expiry, who);
            out.push(json!({ "urls": self.turn, "username": username, "credential": credential }));
        }
        Value::Array(out)
    }
}

/// A TURN login valid until `expiry` (Unix seconds), as coturn's shared
/// secret checks it.
fn login(secret: &str, expiry: u64, who: &str) -> (String, String) {
    use aws_lc_rs::hmac;
    let username = format!("{expiry}:{who}");
    let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, secret.as_bytes());
    let tag = hmac::sign(&key, username.as_bytes());
    (username, base64::engine::general_purpose::STANDARD.encode(tag.as_ref()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turn_login() {
        // Python's hmac and base64, on the same input.
        let (username, password) = login("turn-secret", 1_800_000_000, "texel-ABCDEF-1");
        assert_eq!(username, "1800000000:texel-ABCDEF-1");
        assert_eq!(password, "1kpa47duDS0HbxztBuuNiqwXgM4=");
    }

    #[test]
    fn servers() {
        let none = Ice::new(
            vec![" ".into()],
            vec!["turn:t:3478".into()],
            None,
            Duration::from_secs(60),
        );
        assert!(!none.configured(), "TURN without its secret, and blank STUN");
        let ice = Ice::new(
            vec!["stun:t:3478".into()],
            vec!["turn:t:3478?transport=udp".into(), "turns:t:5349".into()],
            Some("s".into()),
            Duration::from_secs(3600),
        );
        assert!(ice.configured());
        let stun_only = ice.servers("x", false);
        assert_eq!(stun_only, json!([{ "urls": ["stun:t:3478"] }]));
        let both = ice.servers("texel-ABC-2", true);
        let turn = &both[1];
        assert_eq!(turn["urls"], json!(["turn:t:3478?transport=udp", "turns:t:5349"]));
        let username = turn["username"].as_str().unwrap();
        let (expiry, who) = username.split_once(':').unwrap();
        let expiry: u64 = expiry.parse().unwrap();
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
        assert!((now + 3590..=now + 3610).contains(&expiry));
        assert_eq!(who, "texel-ABC-2");
        assert_eq!(turn["credential"].as_str().unwrap(), login("s", expiry, who).1);
    }
}
