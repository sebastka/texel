//! A room's direct connections: a WebRTC data channel to each other member,
//! unordered and never sent again, that carries the running game's
//! datagrams (inputs) straight to them, besides the server's copies. As the
//! web app's (its peers.ts), which is at the other end of some: the member
//! with the lower id makes the offer; offers, answers and candidates go
//! over the room's WebSocket ("rtc" messages); the STUN and TURN servers
//! are the server's, with logins of a few hours.
//!
//! A connection that fails, or breaks, is tried again for as long as both
//! are in the room, less and less often. Each attempt has a number, so that
//! messages of an earlier one do not disturb it.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use bytes::BytesMut;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::time::Instant;
use webrtc::data_channel::{DataChannel, DataChannelEvent, RTCDataChannelInit};
use webrtc::peer_connection::turn_tls::{TurnTlsConfig, TurnTlsTrust};
use webrtc::peer_connection::{
    PeerConnection, PeerConnectionBuilder, PeerConnectionEventHandler, RTCConfigurationBuilder, RTCIceCandidateInit,
    RTCIceCandidateType, RTCIceServer, RTCIceTransportPolicy, RTCPeerConnectionIceErrorEvent,
    RTCPeerConnectionIceEvent, RTCPeerConnectionState, RTCSdpType, RTCSessionDescription, RTCStatsReportEntry,
    SettingEngineBuilder, StatsSelector,
};

use crate::lock;

/// How long a connection may take to open before it counts as failed.
const OPEN_WITHIN: Duration = Duration::from_secs(25);
/// How long after each failure in a row the next attempt starts (then the
/// last of these).
const RETRY_AFTER: [u64; 5] = [3, 10, 30, 60, 180];
/// One open this long worked: the waits start over.
const STEADY: Duration = Duration::from_secs(60);

/// How a direct connection is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PeerState {
    #[default]
    Connecting,
    Direct,
    /// Through a TURN relay.
    Relayed,
    /// The server's copies carry everything.
    Failed,
}

/// A member's direct connection, as shown.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct PeerStatus {
    pub state: PeerState,
    /// Why the last attempt failed (also while another is under way).
    pub why: Option<&'static str>,
}

/// Why a connection failed, as the side that says so sees it (the web
/// app's words for them, which go between the two).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Why {
    /// The relay refused the login the server gave.
    Login,
    /// The relay gives no more connections.
    Full,
    /// Neither STUN nor the relay answered.
    Blocked,
    /// The relay gave no way through.
    Relay,
    /// The other side did not reply.
    NoAnswer,
    /// Both knew addresses to try, none got through.
    NoPath,
    /// It was open, and stopped.
    Broke,
    /// A step was refused.
    Error,
}

impl Why {
    fn mine(self) -> &'static str {
        match self {
            Self::Login => "the relay refused the login",
            Self::Full => "the relay is full",
            Self::Blocked => "this network, or a VPN on this computer, blocks it",
            Self::Relay => "the relay cannot be reached from here",
            Self::NoAnswer => "their side did not answer",
            Self::NoPath => "no way between the two networks",
            Self::Broke => "it broke",
            Self::Error => "it could not be set up",
        }
    }

    /// When the other side says so, and that is worth telling apart.
    fn theirs(self) -> Option<&'static str> {
        match self {
            Self::Login => Some("the relay refused their login"),
            Self::Blocked => Some("their network, or a VPN on their computer, blocks it"),
            Self::Relay => Some("the relay cannot be reached from their side"),
            Self::Error => Some("it could not be set up on their side"),
            _ => None,
        }
    }

    fn text(self, theirs: bool) -> &'static str {
        self.theirs().filter(|_| theirs).unwrap_or_else(|| self.mine())
    }
}

/// What the connections do outside of themselves.
pub(crate) struct Hooks {
    /// Sends a message over the room's WebSocket.
    pub signal: Box<dyn Fn(&Value) + Send + Sync>,
    /// A datagram came.
    pub receive: Box<dyn Fn(Vec<u8>) + Send + Sync>,
    /// How a connection is changed.
    pub changed: Box<dyn Fn() + Send + Sync>,
    /// What is recorded for the server's administrator.
    pub record: Box<dyn Fn(&'static str, Value) + Send + Sync>,
}

/// A member's connection: its task lasts as long as they are in the room.
struct Link {
    /// The other side's messages.
    tell: UnboundedSender<Value>,
    /// Where datagrams go, while it is open.
    out: Option<UnboundedSender<BytesMut>>,
    status: PeerStatus,
}

/// The direct connections of a room.
pub(crate) struct Peers {
    me: u8,
    ice: Mutex<Vec<RTCIceServer>>,
    links: Mutex<HashMap<u8, Link>>,
    hooks: Hooks,
    runtime: tokio::runtime::Handle,
}

/// What a connection tells its task.
enum Told {
    Candidate(RTCPeerConnectionIceEvent),
    Refused(u16),
    State(RTCPeerConnectionState),
    Open,
    Closed,
}

struct Handler(UnboundedSender<Told>);

#[async_trait::async_trait]
impl PeerConnectionEventHandler for Handler {
    async fn on_ice_candidate(&self, event: RTCPeerConnectionIceEvent) {
        let _ = self.0.send(Told::Candidate(event));
    }

    async fn on_ice_candidate_error(&self, event: RTCPeerConnectionIceErrorEvent) {
        tracing::debug!(url = event.url, code = event.error_code, "ICE: {}", event.error_text);
        let _ = self.0.send(Told::Refused(event.error_code));
    }

    async fn on_connection_state_change(&self, state: RTCPeerConnectionState) {
        let _ = self.0.send(Told::State(state));
    }
}

/// How an attempt ended.
enum End {
    /// They left, or the room did.
    Gone,
    /// The other side started over, with this offer.
    Again(Value),
    Failed {
        why: Why,
        theirs: bool,
        open_for: Option<Duration>,
    },
}

/// Which kinds of addresses one side has.
#[derive(Default)]
struct Kinds {
    srflx: bool,
    relay: bool,
}

fn attempt_of(m: &Value) -> u32 {
    m["attempt"].as_u64().map_or(1, |n| n as u32)
}

fn is_offer(m: &Value) -> bool {
    m["description"]["type"] == "offer"
}

fn servers(ice: &Value) -> Vec<RTCIceServer> {
    let list = |v: &Value| match v {
        Value::String(s) => vec![s.clone()],
        v => serde_json::from_value(v.clone()).unwrap_or_default(),
    };
    let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    ice.as_array()
        .into_iter()
        .flatten()
        .map(|s| RTCIceServer {
            urls: list(&s["urls"]),
            username: text(&s["username"]),
            credential: text(&s["credential"]),
        })
        .collect()
}

/// The relay's certificate is checked as the system checks any.
fn turn_tls() -> anyhow::Result<TurnTlsConfig> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let verifier = rustls_platform_verifier::Verifier::new(provider)?;
    Ok(TurnTlsConfig::new(TurnTlsTrust::Verifier(Arc::new(verifier)))?)
}

impl Peers {
    pub fn new(me: u8, ice: &Value, hooks: Hooks, runtime: tokio::runtime::Handle) -> Arc<Self> {
        Arc::new(Self {
            me,
            ice: Mutex::new(servers(ice)),
            links: Mutex::default(),
            hooks,
            runtime,
        })
    }

    /// The servers, with a new login: for the next attempts.
    pub fn refreshed(&self, ice: &Value) {
        *lock(&self.ice) = servers(ice);
    }

    /// A connection to each of these members (the others closed).
    pub fn sync(self: &Arc<Self>, ids: &[u8]) {
        let mut links = lock(&self.links);
        links.retain(|id, _| ids.contains(id));
        for &id in ids {
            if id != self.me && !links.contains_key(&id) {
                links.insert(id, self.link(id));
            }
        }
    }

    fn link(self: &Arc<Self>, id: u8) -> Link {
        let (tell, heard) = unbounded_channel();
        self.runtime.spawn(keep(Arc::downgrade(self), id, self.me < id, heard));
        Link {
            tell,
            out: None,
            status: PeerStatus::default(),
        }
    }

    /// A signalling message from a member.
    pub fn handle(self: &Arc<Self>, from: u8, message: Value) {
        let mut links = lock(&self.links);
        let link = match links.entry(from) {
            Entry::Occupied(l) => l.into_mut(),
            // Only the one with the lower id offers.
            Entry::Vacant(v) if from < self.me && is_offer(&message) => v.insert(self.link(from)),
            Entry::Vacant(_) => return,
        };
        let _ = link.tell.send(message);
    }

    /// A datagram to every open connection, as from this member.
    pub fn send(&self, data: &[u8]) {
        for link in lock(&self.links).values() {
            if let Some(out) = &link.out {
                let mut copy = BytesMut::from(data);
                if let Some(from) = copy.get_mut(1) {
                    *from = self.me;
                }
                let _ = out.send(copy);
            }
        }
    }

    pub fn status(&self) -> HashMap<u8, PeerStatus> {
        lock(&self.links)
            .iter()
            .map(|(id, l)| (*id, l.status.clone()))
            .collect()
    }

    pub fn close(&self) {
        lock(&self.links).clear();
    }

    fn say(&self, to: u8, attempt: u32, more: Value) {
        let mut v = json!({"type": "rtc", "to": to, "attempt": attempt});
        if let (Some(v), Value::Object(more)) = (v.as_object_mut(), more) {
            v.extend(more);
        }
        (self.hooks.signal)(&v);
    }

    /// Changes a connection as it is shown; nothing when it is gone.
    fn show(&self, id: u8, f: impl FnOnce(&mut Link)) {
        let changed = lock(&self.links).get_mut(&id).is_some_and(|l| {
            let before = l.status.clone();
            f(l);
            l.status != before
        });
        if changed {
            (self.hooks.changed)();
        }
    }
}

/// The connection to a member: attempt after attempt, until they are gone
/// (`heard` ends).
async fn keep(peers: Weak<Peers>, id: u8, offers: bool, mut heard: UnboundedReceiver<Value>) {
    let mut attempt = 1;
    let mut failures = 0;
    let mut first = None;
    loop {
        let end = run(&peers, id, attempt, offers, first.take(), &mut heard).await;
        let (mut why, open_for) = match end {
            End::Gone => return,
            End::Again(offer) => {
                attempt = attempt_of(&offer);
                first = Some(offer);
                continue;
            }
            End::Failed { why, theirs, open_for } => {
                let Some(p) = peers.upgrade() else { return };
                tracing::info!(to = id, attempt, ?why, theirs, "no direct connection");
                // The other side may not know: the channel says nothing
                // before it opens.
                if !theirs {
                    p.say(id, attempt, json!({"failed": why}));
                }
                (p.hooks.signal)(&json!({"type": "ice"}));
                p.show(id, |l| {
                    l.out = None;
                    l.status = PeerStatus {
                        state: PeerState::Failed,
                        why: Some(why.text(theirs)),
                    };
                });
                ((!theirs).then_some(why), open_for)
            }
        };
        failures = if open_for.is_some_and(|t| t > STEADY) {
            1
        } else {
            failures + 1
        };
        let again = Duration::from_secs(RETRY_AFTER[failures.min(RETRY_AFTER.len()) - 1]);
        let until = Instant::now() + again;
        loop {
            let m = tokio::select! {
                m = heard.recv() => m,
                () = tokio::time::sleep_until(until), if offers => {
                    attempt += 1;
                    break;
                }
            };
            let Some(m) = m else { return };
            if !offers && is_offer(&m) {
                attempt = attempt_of(&m);
                first = Some(m);
                break;
            }
            // Both gave up: what they know tells more than "no way".
            if matches!(why, Some(Why::NoPath | Why::NoAnswer))
                && attempt_of(&m) == attempt
                && let Ok(said) = Why::deserialize(&m["failed"])
                && let Some(text) = said.theirs()
            {
                why = None;
                let Some(p) = peers.upgrade() else { return };
                p.show(id, |l| l.status.why = Some(text));
            }
        }
        let Some(p) = peers.upgrade() else { return };
        // (Why the last one failed stays shown.)
        p.show(id, |l| l.status.state = PeerState::Connecting);
    }
}

type Connection = (Arc<dyn PeerConnection>, Arc<dyn DataChannel>);

async fn connection(ice: Vec<RTCIceServer>, tell: UnboundedSender<Told>) -> anyhow::Result<Connection> {
    // Diagnostics: through the relay only.
    let relay = std::env::var_os("TEXEL_ICE_RELAY").is_some_and(|v| v == "1");
    let config = RTCConfigurationBuilder::default()
        .with_ice_servers(ice)
        .with_ice_transport_policy(if relay {
            RTCIceTransportPolicy::Relay
        } else {
            RTCIceTransportPolicy::All
        })
        .build();
    let mut engine = SettingEngineBuilder::new();
    match turn_tls() {
        Ok(tls) => engine = engine.with_turn_tls(tls),
        Err(e) => tracing::warn!(error = format!("{e:#}"), "no relay over TLS"),
    }
    let pc = PeerConnectionBuilder::new()
        .with_configuration(config)
        .with_setting_engine(engine.build())
        .with_handler(Arc::new(Handler(tell)))
        .with_udp_addrs(vec!["0.0.0.0:0", "[::]:0"])
        .build()
        .await?;
    // Both sides make the same channel: nothing to announce.
    let channel = pc
        .create_data_channel(
            "inputs",
            Some(RTCDataChannelInit {
                negotiated: Some(0),
                ordered: false,
                max_retransmits: Some(0),
                ..RTCDataChannelInit::default()
            }),
        )
        .await?;
    Ok((Arc::new(pc), channel))
}

/// One attempt, to its end.
async fn run(
    peers: &Weak<Peers>,
    id: u8,
    attempt: u32,
    offers: bool,
    first: Option<Value>,
    heard: &mut UnboundedReceiver<Value>,
) -> End {
    let (tell, mut told) = unbounded_channel();
    let Some(ice) = peers.upgrade().map(|p| lock(&p.ice).clone()) else {
        return End::Gone;
    };
    let (pc, channel) = match connection(ice.clone(), tell.clone()).await {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!(error = format!("{e:#}"), "no direct connection can be made");
            return End::Failed {
                why: Why::Error,
                theirs: false,
                open_for: None,
            };
        }
    };
    // What comes, as it comes: not behind the rest.
    let reading = tokio::spawn({
        let (peers, channel) = (peers.clone(), channel.clone());
        async move {
            while let Some(e) = channel.poll().await {
                match e {
                    DataChannelEvent::OnOpen => {
                        let _ = tell.send(Told::Open);
                    }
                    DataChannelEvent::OnMessage(m) if m.data.len() >= 3 => {
                        let Some(p) = peers.upgrade() else { return };
                        // Who sent it is who this channel goes to, whatever
                        // it says.
                        let mut data = m.data.to_vec();
                        data[1] = id;
                        (p.hooks.receive)(data);
                    }
                    _ => {}
                }
            }
            let _ = tell.send(Told::Closed);
        }
    });
    let mut attempt = Attempt {
        peers,
        id,
        attempt,
        pc: pc.clone(),
        channel,
        ice,
        mine: Kinds::default(),
        errors: Vec::new(),
        described: false,
        early: Vec::new(),
        relayed_there: false,
        opened: None,
        started: Instant::now(),
        offers,
    };
    let end = match attempt.go(offers, first, heard, &mut told).await {
        Ok(end) => end,
        Err(e) => {
            tracing::warn!(error = format!("{e:#}"), "a direct connection's step was refused");
            attempt.failed(Some(Why::Error))
        }
    };
    if let End::Failed { why, theirs, open_for } = &end {
        let kind = if open_for.is_some() {
            "direct-lost"
        } else {
            "direct-failed"
        };
        attempt.record(kind, json!({"why": why, "theirs": theirs}));
    }
    if let Some(p) = peers.upgrade() {
        p.show(id, |l| l.out = None);
    }
    reading.abort();
    let _ = pc.close().await;
    end
}

struct Attempt<'a> {
    peers: &'a Weak<Peers>,
    id: u8,
    attempt: u32,
    pc: Arc<dyn PeerConnection>,
    channel: Arc<dyn DataChannel>,
    ice: Vec<RTCIceServer>,
    mine: Kinds,
    /// What STUN and TURN servers answered.
    errors: Vec<u16>,
    /// The other side's description came.
    described: bool,
    /// Its candidates that came before.
    early: Vec<RTCIceCandidateInit>,
    /// It goes through a relay, the other side says.
    relayed_there: bool,
    opened: Option<Instant>,
    started: Instant,
    offers: bool,
}

impl Attempt<'_> {
    fn say(&self, more: Value) {
        if let Some(p) = self.peers.upgrade() {
            p.say(self.id, self.attempt, more);
        }
    }

    fn record(&self, kind: &'static str, more: Value) {
        let mut v = json!({
            "to": self.id,
            "attempt": self.attempt,
            "offers": self.offers,
            "ms": self.started.elapsed().as_millis() as u64,
            "mine": {"srflx": self.mine.srflx, "relay": self.mine.relay},
            "errors": self.errors.iter().map(|code| json!({"code": code})).collect::<Vec<_>>(),
        });
        if let (Some(v), Value::Object(more)) = (v.as_object_mut(), more) {
            v.extend(more);
        }
        if let Some(p) = self.peers.upgrade() {
            (p.hooks.record)(kind, v);
        }
    }

    async fn go(
        &mut self,
        offers: bool,
        first: Option<Value>,
        heard: &mut UnboundedReceiver<Value>,
        told: &mut UnboundedReceiver<Told>,
    ) -> anyhow::Result<End> {
        if offers {
            let offer = self.pc.create_offer(None).await?;
            self.describe(offer).await?;
        }
        if let Some(m) = first {
            self.heard(m).await?;
        }
        let late = tokio::time::sleep(OPEN_WITHIN);
        tokio::pin!(late);
        loop {
            tokio::select! {
                m = heard.recv() => {
                    let Some(m) = m else { return Ok(End::Gone) };
                    // An offer again: the other side started over.
                    if !offers && is_offer(&m) && (self.described || attempt_of(&m) != self.attempt) {
                        return Ok(End::Again(m));
                    }
                    if attempt_of(&m) != self.attempt {
                        continue;
                    }
                    if let Ok(why) = Why::deserialize(&m["failed"]) {
                        return Ok(End::Failed { why, theirs: true, open_for: self.open_for() });
                    }
                    self.heard(m).await?;
                }
                t = told.recv() => match t {
                    Some(Told::Candidate(e)) => {
                        match e.candidate.typ {
                            RTCIceCandidateType::Srflx => self.mine.srflx = true,
                            RTCIceCandidateType::Relay => self.mine.relay = true,
                            _ => {}
                        }
                        let mut c = e.candidate.to_json()?;
                        // (Its server's address is this side's business.)
                        c.url = None;
                        self.say(json!({"candidate": c}));
                    }
                    Some(Told::Refused(code)) => self.errors.push(code),
                    Some(Told::Open) => self.open().await,
                    Some(Told::State(RTCPeerConnectionState::Failed) | Told::Closed) | None => {
                        return Ok(self.failed(None));
                    }
                    Some(Told::State(_)) => {}
                },
                () = &mut late, if self.opened.is_none() => return Ok(self.failed(None)),
            }
        }
    }

    async fn describe(&mut self, d: RTCSessionDescription) -> anyhow::Result<()> {
        self.pc.set_local_description(d).await?;
        let d = self.pc.local_description().await;
        self.say(json!({"description": d}));
        Ok(())
    }

    async fn heard(&mut self, m: Value) -> anyhow::Result<()> {
        if m["relayed"] == true {
            self.relayed_there = true;
            if self.opened.is_some() {
                self.show(PeerState::Relayed);
            }
        } else if m["candidate"].is_object() {
            let c: RTCIceCandidateInit = serde_json::from_value(m["candidate"].clone())?;
            // (An empty one: there are no more.)
            if c.candidate.is_empty() {
            } else if self.described {
                self.add(c).await;
            } else {
                self.early.push(c);
            }
        } else if m["description"].is_object() {
            let d: RTCSessionDescription = serde_json::from_value(m["description"].clone())?;
            let offer = d.sdp_type == RTCSdpType::Offer;
            self.pc.set_remote_description(d).await?;
            self.described = true;
            for c in std::mem::take(&mut self.early) {
                self.add(c).await;
            }
            if offer {
                let answer = self.pc.create_answer(None).await?;
                self.describe(answer).await?;
            }
        }
        Ok(())
    }

    /// An address of the other side: one that is refused is one less.
    async fn add(&self, c: RTCIceCandidateInit) {
        if let Err(e) = self.pc.add_ice_candidate(c).await {
            tracing::debug!(error = %e, "a candidate was refused");
        }
    }

    fn show(&self, state: PeerState) {
        if let Some(p) = self.peers.upgrade() {
            p.show(self.id, |l| l.status = PeerStatus { state, why: None });
        }
    }

    /// Open: straight to the member, or through a relay?
    async fn open(&mut self) {
        self.opened = Some(Instant::now());
        let stats = self.pc.get_stats(std::time::Instant::now(), StatsSelector::None).await;
        let kind = |id: &str| match stats.get(id) {
            Some(RTCStatsReportEntry::LocalCandidate(c) | RTCStatsReportEntry::RemoteCandidate(c)) => {
                Some(c.candidate_type)
            }
            _ => None,
        };
        let pair = stats.candidate_pairs().find(|p| p.nominated);
        let (here, there) = pair.map_or((None, None), |p| {
            (kind(&p.local_candidate_id), kind(&p.remote_candidate_id))
        });
        let relay = Some(RTCIceCandidateType::Relay);
        if here == relay {
            self.say(json!({"relayed": true}));
        }
        tracing::info!(
            to = self.id,
            attempt = self.attempt,
            ?here,
            ?there,
            "a direct connection is open"
        );
        let word = |k: Option<RTCIceCandidateType>| k.map(|k| k.to_string());
        self.record(
            "direct-open",
            json!({"route": {"local": word(here), "remote": word(there)}}),
        );
        let (out, mut data) = unbounded_channel();
        let channel = self.channel.clone();
        tokio::spawn(async move {
            while let Some(d) = data.recv().await {
                // Lost, like any, when it cannot go.
                if channel.send(d).await.is_err() {
                    return;
                }
            }
        });
        if let Some(p) = self.peers.upgrade() {
            p.show(self.id, |l| l.out = Some(out));
        }
        self.show(if self.relayed_there || here == relay || there == relay {
            PeerState::Relayed
        } else {
            PeerState::Direct
        });
    }

    fn open_for(&self) -> Option<Duration> {
        self.opened.map(|t| t.elapsed())
    }

    /// `why`: None, to find out.
    fn failed(&self, why: Option<Why>) -> End {
        let broke = self.opened.map(|_| Why::Broke);
        End::Failed {
            why: why.or(broke).unwrap_or_else(|| self.reason()),
            theirs: false,
            open_for: self.open_for(),
        }
    }

    /// What this side can tell of a connection that did not open.
    fn reason(&self) -> Why {
        if !self.described {
            return Why::NoAnswer;
        }
        let has = |kind: &str| self.ice.iter().flat_map(|s| &s.urls).any(|u| u.starts_with(kind));
        let (stun, turn) = (has("stun"), has("turn"));
        if turn && !self.mine.relay {
            // STUN's codes, from TURN: unauthorised, forbidden, a stale
            // login; over the user's quota, out of ports.
            if self.errors.iter().any(|c| [401, 403, 438, 441].contains(c)) {
                return Why::Login;
            }
            if self.errors.iter().any(|c| [486, 508].contains(c)) {
                return Why::Full;
            }
            return if stun && self.mine.srflx {
                Why::Relay
            } else {
                Why::Blocked
            };
        }
        if stun && !self.mine.srflx && !self.mine.relay {
            return Why::Blocked;
        }
        Why::NoPath
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Slot = Arc<Mutex<Option<Arc<Peers>>>>;
    /// Who got what.
    type Got = UnboundedReceiver<(u8, Vec<u8>)>;

    /// Two members whose messages reach each other as the server has them.
    fn pair(ice: &Value) -> ([Arc<Peers>; 2], Got) {
        let slots: [Slot; 2] = Default::default();
        let (got, came) = unbounded_channel();
        let made = [1u8, 2].map(|me| {
            let other = slots[usize::from(2 - me)].clone();
            let got = got.clone();
            let hooks = Hooks {
                signal: Box::new(move |v| {
                    if v["type"] == "rtc"
                        && let Some(p) = &*lock(&other)
                    {
                        p.handle(me, v.clone());
                    }
                }),
                receive: Box::new(move |d| {
                    let _ = got.send((me, d));
                }),
                changed: Box::new(|| {}),
                record: Box::new(|_, _| {}),
            };
            Peers::new(me, ice, hooks, tokio::runtime::Handle::current())
        });
        for (slot, p) in slots.iter().zip(&made) {
            *lock(slot) = Some(p.clone());
        }
        (made, came)
    }

    async fn state(p: &Peers, id: u8, want: PeerState) -> PeerStatus {
        for _ in 0..600 {
            if let Some(s) = p.status().get(&id)
                && s.state == want
            {
                return s.clone();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("{want:?} never came: {:?}", p.status());
    }

    /// A build's sandbox may have nothing but the loopback.
    fn network() -> bool {
        std::net::UdpSocket::bind("0.0.0.0:0").is_ok_and(|s| s.connect("192.0.2.1:9").is_ok())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn two_members_connect_and_say_who_they_are() {
        if !network() {
            return;
        }
        let ([a, b], mut came) = pair(&json!([]));
        a.sync(&[1, 2]);
        b.sync(&[1, 2]);
        state(&a, 2, PeerState::Direct).await;
        state(&b, 1, PeerState::Direct).await;
        // Whoever it says it is from: the channel's other end.
        a.send(&[7, 99, 3, 4]);
        assert_eq!(came.recv().await.unwrap(), (2, vec![7, 1, 3, 4]));
        b.send(&[8, 0, 5]);
        assert_eq!(came.recv().await.unwrap(), (1, vec![8, 2, 5]));
        // One leaves: the other's side breaks, or is told by the room.
        b.close();
        assert!(b.status().is_empty());
        a.sync(&[1]);
        assert!(a.status().is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn giving_up_says_why_and_the_next_attempt_works() {
        if !network() {
            return;
        }
        let ([a, b], _came) = pair(&json!([]));
        a.sync(&[1, 2]);
        b.sync(&[1, 2]);
        state(&a, 2, PeerState::Direct).await;
        // The other side says it gave up: tried again, in 3 s.
        a.handle(2, json!({"type": "rtc", "attempt": 1, "failed": "blocked"}));
        let s = state(&a, 2, PeerState::Failed).await;
        assert_eq!(s.why, Why::Blocked.theirs());
        state(&a, 2, PeerState::Direct).await;
        state(&b, 1, PeerState::Direct).await;
    }

    #[test]
    fn servers_are_read_as_browsers_do() {
        let ice = json!([{"urls": ["stun:t:3478"]}, {"urls": "turns:t:5349", "username": "u", "credential": "c"}]);
        let s = servers(&ice);
        assert_eq!((s[0].urls.len(), s[1].urls[0].as_str()), (1, "turns:t:5349"));
        assert_eq!((s[1].username.as_str(), s[1].credential.as_str()), ("u", "c"));
        assert_eq!(serde_json::to_value(Why::NoAnswer).unwrap(), "no-answer");
    }
}
