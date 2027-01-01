//! Limits per client address, for visitors (players without an account):
//! the rooms they open at once and per hour, and their requests to the
//! routes they reach without an account (the catalog, the open-source
//! BIOSes). Users are not limited here.
//!
//! The address is the connection's, unless it comes from a trusted proxy
//! (`TEXEL_TRUSTED_PROXIES`: an Ingress, a reverse proxy), whose
//! `X-Forwarded-For` then names it. Without that setting behind a proxy,
//! every visitor shares the proxy's address and its limits: set it there.
//! IPv6 addresses count by their /64, what one subscriber usually gets.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use axum::extract::{ConnectInfo, FromRequestParts};
use axum::http::HeaderMap;
use axum::http::request::Parts;
use ipnet::IpNet;

use crate::state::AppState;

/// A trusted proxy: an address or a network (`10.0.0.0/8`).
pub fn parse_proxy(s: &str) -> Result<IpNet, String> {
    let s = s.trim();
    s.parse::<IpNet>()
        .or_else(|_| s.parse::<IpAddr>().map(IpNet::from))
        .map_err(|_| format!("not an address or a network: {s}"))
}

/// The client's address, as limits count it; `None` when the connection's
/// is not known (in tests: no limits then).
pub struct Client(pub Option<IpAddr>);

impl FromRequestParts<Arc<AppState>> for Client {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, state: &Arc<AppState>) -> Result<Self, Self::Rejection> {
        let peer = parts.extensions.get::<ConnectInfo<SocketAddr>>().map(|c| c.0.ip());
        Ok(Self(peer.map(|p| {
            client_address(p, &parts.headers, &state.config.trusted_proxies)
        })))
    }
}

/// The client behind `peer`: the last address of `X-Forwarded-For` that is
/// not a trusted proxy, walking back from the peer while it is trusted
/// (each proxy appends the address it got the request from); counted by
/// `key`.
fn client_address(peer: IpAddr, headers: &HeaderMap, trusted: &[IpNet]) -> IpAddr {
    let is_trusted = |a: &IpAddr| trusted.iter().any(|n| n.contains(a));
    let mut client = canonical(peer);
    if is_trusted(&client) {
        let forwarded = headers
            .get_all("x-forwarded-for")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(','))
            .collect::<Vec<_>>();
        for hop in forwarded.iter().rev() {
            // Garbage from the client: what it claims cannot be trusted
            // past this point; the last good address stands.
            let Ok(a) = hop.trim().parse::<IpAddr>() else { break };
            client = canonical(a);
            if !is_trusted(&client) {
                break;
            }
        }
    }
    key(client)
}

/// IPv4 as itself (also when mapped into IPv6).
fn canonical(a: IpAddr) -> IpAddr {
    match a {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(a, IpAddr::V4),
        v4 => v4,
    }
}

/// What limits count: an IPv4 address, an IPv6 address's /64.
fn key(a: IpAddr) -> IpAddr {
    match a {
        IpAddr::V6(v6) => {
            let s = v6.segments();
            IpAddr::V6(Ipv6Addr::new(s[0], s[1], s[2], s[3], 0, 0, 0, 0))
        }
        v4 => v4,
    }
}

/// So many events per period by address, in bursts of up to as many (a
/// token bucket each). Or by anything else that tells clients apart.
pub struct Limiter<K = IpAddr> {
    capacity: f64,
    per_second: f64,
    buckets: Mutex<HashMap<K, (f64, Instant)>>,
}

/// Buckets kept before the full ones (idle addresses) are dropped.
const KEPT: usize = 10_000;

impl<K: Copy + Eq + std::hash::Hash> Limiter<K> {
    /// `count` per `period`; 0: no limit.
    pub fn new(count: u32, period: Duration) -> Self {
        Self {
            capacity: f64::from(count),
            per_second: f64::from(count) / period.as_secs_f64(),
            buckets: Mutex::default(),
        }
    }

    /// Takes one from `client`'s bucket: false when it is empty. Unknown
    /// clients are not limited.
    pub fn allow(&self, client: Option<K>) -> bool {
        self.allow_at(client, Instant::now())
    }

    /// Whether `allow` would: nothing taken.
    pub fn would_allow(&self, client: Option<K>) -> bool {
        let Some(client) = client else { return true };
        if self.capacity == 0.0 {
            return true;
        }
        let buckets = self.buckets.lock().unwrap_or_else(PoisonError::into_inner);
        buckets
            .get(&client)
            .is_none_or(|(tokens, at)| tokens + at.elapsed().as_secs_f64() * self.per_second >= 1.0)
    }

    fn allow_at(&self, client: Option<K>, now: Instant) -> bool {
        let Some(client) = client else { return true };
        if self.capacity == 0.0 {
            return true;
        }
        let mut buckets = self.buckets.lock().unwrap_or_else(PoisonError::into_inner);
        if buckets.len() >= KEPT {
            let (capacity, rate) = (self.capacity, self.per_second);
            buckets
                .retain(|_, (tokens, at)| *tokens + now.saturating_duration_since(*at).as_secs_f64() * rate < capacity);
        }
        let (tokens, at) = buckets.entry(client).or_insert((self.capacity, now));
        *tokens = (*tokens + now.saturating_duration_since(*at).as_secs_f64() * self.per_second).min(self.capacity);
        *at = now;
        if *tokens < 1.0 {
            return false;
        }
        *tokens -= 1.0;
        true
    }
}

/// The limits on visitors, from the configuration.
pub struct VisitorLimits {
    /// Rooms open at once by one address.
    pub rooms_at_once: usize,
    /// Rooms opened by one address per hour.
    pub rooms: Limiter,
    /// Requests by one address to the routes visitors reach, per minute.
    pub requests: Limiter,
}

impl VisitorLimits {
    pub fn new(config: &crate::Config) -> Self {
        Self {
            rooms_at_once: config.visitor_rooms_at_once,
            rooms: Limiter::new(config.visitor_rooms_per_hour, Duration::from_secs(3600)),
            requests: Limiter::new(config.visitor_requests_per_minute, Duration::from_secs(60)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    fn forwarded(v: &[&str]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for x in v {
            h.append("x-forwarded-for", x.parse().unwrap());
        }
        h
    }

    #[test]
    fn addresses() {
        let proxies = [parse_proxy("10.0.0.0/8").unwrap(), parse_proxy("192.168.1.2").unwrap()];
        // Not from a proxy: the header is the client's say, ignored.
        assert_eq!(
            client_address(ip("203.0.113.7"), &forwarded(&["1.2.3.4"]), &proxies),
            ip("203.0.113.7")
        );
        // From a proxy: the last address it did not add itself.
        assert_eq!(
            client_address(ip("10.1.2.3"), &forwarded(&["1.2.3.4, 203.0.113.7"]), &proxies),
            ip("203.0.113.7")
        );
        // Through two proxies, the header in two lines.
        assert_eq!(
            client_address(
                ip("10.1.2.3"),
                &forwarded(&["6.6.6.6, 203.0.113.7", "192.168.1.2"]),
                &proxies
            ),
            ip("203.0.113.7")
        );
        // Garbage: the last good address.
        assert_eq!(
            client_address(ip("10.1.2.3"), &forwarded(&["nonsense, 192.168.1.2"]), &proxies),
            ip("192.168.1.2")
        );
        // From a proxy, no header: the proxy.
        assert_eq!(
            client_address(ip("10.1.2.3"), &HeaderMap::new(), &proxies),
            ip("10.1.2.3")
        );
        // No proxies configured: the connection's.
        assert_eq!(
            client_address(ip("10.1.2.3"), &forwarded(&["1.2.3.4"]), &[]),
            ip("10.1.2.3")
        );
        // IPv6 by its /64; IPv4 mapped as IPv4.
        assert_eq!(
            client_address(ip("2001:db8:1:2:3:4:5:6"), &HeaderMap::new(), &[]),
            ip("2001:db8:1:2::")
        );
        assert_eq!(
            client_address(ip("::ffff:203.0.113.7"), &HeaderMap::new(), &[]),
            ip("203.0.113.7")
        );
        assert!(parse_proxy("not an address").is_err());
    }

    #[test]
    fn buckets() {
        let l = Limiter::new(3, Duration::from_secs(60));
        let (a, b) = (Some(ip("203.0.113.7")), Some(ip("203.0.113.8")));
        let t = Instant::now();
        assert!((0..3).all(|_| l.allow_at(a, t)));
        assert!(!l.allow_at(a, t));
        // Others have their own.
        assert!(l.allow_at(b, t));
        // One back every 20 s.
        assert!(!l.allow_at(a, t + Duration::from_secs(19)));
        assert!(l.allow_at(a, t + Duration::from_secs(40)));
        // Unknown clients, and no limit.
        assert!((0..10).all(|_| l.allow_at(None, t)));
        let none = Limiter::new(0, Duration::from_secs(60));
        assert!((0..10).all(|_| none.allow_at(a, t)));
    }
}
