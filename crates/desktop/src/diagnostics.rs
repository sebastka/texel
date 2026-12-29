//! How well games and rooms run, told to the server while its administrator
//! has it recorded, as browsers do: speed, stalls, connections, what draws,
//! what went wrong, and what the player reports. A room's key comes with
//! its welcome; a game of the server's played alone asks for one. Without a
//! key nothing is kept here nor sent, and nothing ever is of the games of
//! this computer played alone.
//!
//! Never told: chat, passwords, logins, what is on memory cards.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};
use texel_player::netplay::{Stage, Status};

use crate::server::{Link, status_of};
use crate::{App, Event, lock};

/// How often events are sent, and speed is summed up.
const SEND_EVERY: Duration = Duration::from_secs(5);
pub(crate) const SUM_EVERY: Duration = Duration::from_secs(15);
/// Events kept while the server cannot be reached, and sent at once.
const MAX_WAITING: usize = 500;
const MAX_BATCH: usize = 100;
/// Errors and warnings told per session, and how often the same one.
const MAX_LOGS: usize = 200;
const MAX_SAME: u32 = 3;
const MAX_TEXT: usize = 1000;
/// Once a session is over, what is left is tried this often.
const LAST_TRIES: u32 = 6;

struct Waiting {
    kind: &'static str,
    at: Instant,
    data: Value,
}

pub(crate) struct Recorder {
    link: Arc<Link>,
    key: String,
    waiting: Mutex<VecDeque<Waiting>>,
    said: Mutex<HashMap<String, u32>>,
    speed: Mutex<Speed>,
    /// The session is over, or the server wants no more.
    over: AtomicBool,
    /// One batch at a time, in order.
    sending: tokio::sync::Mutex<()>,
}

/// Sums up what the player says each second.
struct Speed {
    since: Instant,
    fps: Vec<f32>,
    size: (u32, u32),
    stalls: u32,
    stalled: Duration,
    stalled_at: Option<Instant>,
    waiting_for: BTreeSet<String>,
    net: Option<Status>,
    replayed: u32,
    rtt: Option<f64>,
}

impl Default for Speed {
    fn default() -> Self {
        Self {
            since: Instant::now(),
            fps: Vec::new(),
            size: (0, 0),
            stalls: 0,
            stalled: Duration::ZERO,
            stalled_at: None,
            waiting_for: BTreeSet::new(),
            net: None,
            replayed: 0,
            rtt: None,
        }
    }
}

impl Speed {
    /// The sum since the last one, if anything ran.
    fn sum(&mut self) -> Option<Value> {
        let now = Instant::now();
        if let Some(at) = self.stalled_at {
            self.stalled += now - at;
            self.stalled_at = Some(now);
        }
        let n = self.fps.len();
        let sum = (n > 0 || !self.stalled.is_zero()).then(|| {
            let mean = self.fps.iter().sum::<f32>() / n.max(1) as f32;
            let lowest = self.fps.iter().copied().reduce(f32::min).unwrap_or(0.0);
            let mut v = json!({
                "seconds": (now - self.since).as_secs_f32().round(),
                "fps": mean.round(),
                "fpsLowest": lowest.round(),
                "size": format!("{}×{}", self.size.0, self.size.1),
            });
            if let Some(net) = &self.net {
                v["stalls"] = self.stalls.into();
                v["stalledMs"] = (self.stalled.as_millis() as u64).into();
                v["waitingFor"] = json!(self.waiting_for);
                v["delay"] = net.delay.into();
                v["replayed"] = self.replayed.into();
                v["rtt"] = self.rtt.map(f64::round).into();
            }
            v
        });
        *self = Self {
            size: self.size,
            stalled_at: self.stalled_at,
            net: self.net.take(),
            rtt: self.rtt,
            ..Self::default()
        };
        sum
    }
}

fn cut(text: &str) -> String {
    text.chars().take(MAX_TEXT).collect()
}

impl Recorder {
    fn new(link: Arc<Link>, key: String, gpu: Option<&str>, on: &tokio::runtime::Handle) -> Arc<Self> {
        let r = Arc::new(Self {
            link,
            key,
            waiting: Mutex::default(),
            said: Mutex::default(),
            speed: Mutex::default(),
            over: AtomicBool::new(false),
            sending: tokio::sync::Mutex::default(),
        });
        r.add("browser", computer(gpu));
        let sender = r.clone();
        on.spawn(async move {
            while !sender.over.load(Ordering::Relaxed) {
                tokio::time::sleep(SEND_EVERY).await;
                sender.flush().await;
            }
        });
        r
    }

    pub fn add(&self, kind: &'static str, data: Value) {
        if self.over.load(Ordering::Relaxed) {
            return;
        }
        let mut w = lock(&self.waiting);
        w.push_back(Waiting {
            kind,
            at: Instant::now(),
            data,
        });
        if w.len() > MAX_WAITING {
            w.pop_front();
        }
    }

    fn log(&self, level: &'static str, source: &str, text: &str) {
        {
            let mut said = lock(&self.said);
            if said.len() >= MAX_LOGS && !said.contains_key(text) {
                return;
            }
            let n = said.entry(text.to_owned()).or_default();
            *n += 1;
            if *n > MAX_SAME {
                return;
            }
        }
        self.add(level, json!({"source": source, "text": cut(text)}));
    }

    fn sum_up(&self) {
        if let Some(v) = lock(&self.speed).sum() {
            self.add("game", v);
        }
    }

    fn speed(&self, fps: f32, size: (u32, u32)) {
        let due = {
            let mut s = lock(&self.speed);
            s.fps.push(fps);
            s.size = size;
            s.since.elapsed() >= SUM_EVERY
        };
        if due {
            self.sum_up();
        }
    }

    /// The room's game, as this member runs it: when it waits, and for whom.
    fn net(&self, now: &Status, rtt: Option<f64>) {
        let mut s = lock(&self.speed);
        let before = s.net.replace(now.clone());
        s.rtt = rtt;
        let was = before.as_ref().map(|b| b.stage);
        if was != Some(now.stage) || before.as_ref().map(|b| b.epoch) != Some(now.epoch) {
            // Stalls come and go: summed up.
            let told = match now.stage {
                Stage::Playing => was != Some(Stage::Stalled),
                Stage::Stalled => false,
                _ => true,
            };
            if told {
                self.add("game-state", json!({"state": now.stage, "epoch": now.epoch}));
            }
        }
        if now.stage == Stage::Stalled {
            if s.stalled_at.is_none() {
                s.stalled_at = Some(Instant::now());
                s.stalls += 1;
            }
            s.waiting_for.extend(now.waiting_for.iter().cloned());
        } else if let Some(at) = s.stalled_at.take() {
            s.stalled += at.elapsed();
        }
        s.replayed = s.replayed.max(now.replayed.unwrap_or(0));
        if now.stage == Stage::Ended {
            s.net = None;
        }
        if let Some(note) = &now.note
            && before.is_none_or(|b| b.note.as_ref() != Some(note))
        {
            self.add("note", json!({"text": cut(note)}));
        }
    }

    /// Sends what waits; whether nothing is left.
    async fn flush(&self) -> bool {
        let _one = self.sending.lock().await;
        loop {
            let events: Vec<Waiting> = {
                let mut w = lock(&self.waiting);
                let n = w.len().min(MAX_BATCH);
                w.drain(..n).collect()
            };
            if events.is_empty() {
                return true;
            }
            let body = json!({
                "key": self.key,
                "events": events.iter().map(|e| json!({
                    "kind": e.kind,
                    "ago": e.at.elapsed().as_millis() as u64,
                    "data": e.data,
                })).collect::<Vec<_>>(),
            });
            let Err(e) = self.link.post("diagnostics/events", &body).await else {
                continue;
            };
            match status_of(&e) {
                // Not recorded any more.
                Some(410) => {
                    self.over.store(true, Ordering::Relaxed);
                    lock(&self.waiting).clear();
                    return true;
                }
                // Refused before it reached the server (a proxy), out of
                // reach, or in trouble: later.
                None | Some(401 | 403 | 429 | 500..) => {
                    let mut w = lock(&self.waiting);
                    for e in events.into_iter().rev() {
                        w.push_front(e);
                    }
                    return false;
                }
                // Else they would never pass.
                Some(s) => tracing::debug!(status = s, "the server does not take what is recorded"),
            }
        }
    }

    /// The session is over: what is left goes, tried a few times.
    fn end(self: Arc<Self>, on: &tokio::runtime::Handle) {
        self.sum_up();
        self.over.store(true, Ordering::Relaxed);
        on.spawn(async move {
            for _ in 0..LAST_TRIES {
                if self.flush().await {
                    return;
                }
                tokio::time::sleep(SEND_EVERY).await;
            }
        });
    }
}

/// This computer, as browsers tell theirs.
fn computer(gpu: Option<&str>) -> Value {
    let read = |path: &str| std::fs::read_to_string(path).unwrap_or_default();
    let release = read("/etc/os-release");
    let system = release.lines().find_map(|l| l.strip_prefix("PRETTY_NAME="));
    let system = system.map_or(std::env::consts::OS, |s| s.trim_matches('"'));
    let memory = read("/proc/meminfo");
    let kib = memory.lines().find_map(|l| l.strip_prefix("MemTotal:"));
    let kib = kib.and_then(|l| l.split_whitespace().next()?.parse::<f64>().ok());
    json!({
        "agent": format!(
            "Texel {} for the desktop ({system}; {})",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::ARCH
        ),
        "cores": std::thread::available_parallelism().map_or(0, std::num::NonZero::get),
        "memoryGb": kib.map(|k| (k / f64::from(1 << 20)).round()),
        "gpu": gpu,
        "webrtc": true,
        "webtransport": true,
    })
}

/// The room's session, and the one of a game played alone.
#[derive(Default)]
pub(crate) struct Recording {
    room: Option<Arc<Recorder>>,
    game: Option<Arc<Recorder>>,
    /// Counts the games played: a key asked for one that stopped since.
    games: u64,
    /// What draws the running game.
    gpu: Option<String>,
}

impl Recording {
    fn current(&self) -> Option<Arc<Recorder>> {
        self.room.clone().or_else(|| self.game.clone())
    }
}

#[derive(Deserialize)]
struct Session {
    key: String,
}

impl App {
    fn recorder(&self) -> Option<Arc<Recorder>> {
        lock(&self.recording).current()
    }

    /// How games run is told to the server now.
    pub fn recorded(&self) -> bool {
        self.recorder().is_some()
    }

    fn tell_recorded(&self) {
        self.tell(Event::Recorded { on: self.recorded() });
    }

    /// Records an event, when recorded.
    pub(crate) fn record(&self, kind: &'static str, data: Value) {
        if let Some(r) = self.recorder() {
            r.add(kind, data);
        }
    }

    pub(crate) fn record_log(&self, level: &'static str, source: &str, text: &str) {
        if let Some(r) = self.recorder() {
            r.log(level, source, text);
        }
    }

    /// The room's key (None: not recorded, or out of the room).
    pub(crate) fn record_room(&self, key: Option<(Arc<Link>, String)>) {
        let on = self.runtime.handle();
        let old = {
            let mut now = lock(&self.recording);
            let new = key.map(|(link, key)| Recorder::new(link, key, now.gpu.as_deref(), on));
            std::mem::replace(&mut now.room, new)
        };
        if let Some(r) = old {
            r.end(on);
        }
        self.tell_recorded();
    }

    /// A game starts: in a room, the room's session has it; else its own,
    /// when it is the server's.
    pub(crate) fn record_game(self: &Arc<Self>, about: Value, of_server: bool) {
        self.record_game_end();
        let (room, mine) = {
            let mut now = lock(&self.recording);
            now.games += 1;
            now.gpu = None;
            (now.room.clone(), now.games)
        };
        if let Some(r) = room {
            *lock(&r.speed) = Speed::default();
            return r.add("game-start", about);
        }
        let Some(link) = self.link().filter(|_| of_server && self.server_answers()) else {
            return;
        };
        let app = self.clone();
        self.runtime.spawn(async move {
            let asked = link.post("diagnostics", &json!({"kind": "game"})).await;
            let Ok(answer) = asked.inspect_err(|e| tracing::debug!(error = format!("{e:#}"), "nothing is recorded"))
            else {
                return;
            };
            // (No content: it is off.)
            let Ok(Session { key }) = answer.json().await else {
                return;
            };
            {
                let mut now = lock(&app.recording);
                if now.games != mine || now.room.is_some() {
                    return;
                }
                let r = Recorder::new(link, key, now.gpu.as_deref(), app.runtime.handle());
                r.add("game-start", about);
                if let Some(gpu) = &now.gpu {
                    r.add("game-running", json!({"renderer": gpu, "scale": app.settings().scale}));
                }
                now.game = Some(r);
            }
            app.tell_recorded();
        });
    }

    pub(crate) fn record_started(&self, renderer: &str) {
        let r = {
            let mut now = lock(&self.recording);
            now.gpu = Some(renderer.to_owned());
            now.current()
        };
        if let Some(r) = r {
            r.add("browser", computer(Some(renderer)));
            r.add(
                "game-running",
                json!({"renderer": renderer, "scale": self.settings().scale}),
            );
        }
    }

    pub(crate) fn record_speed(&self, fps: f32, size: (u32, u32)) {
        if let Some(r) = self.recorder() {
            r.speed(fps, size);
        }
    }

    pub(crate) fn record_net(&self, s: &Status, rtt: Option<f64>) {
        if let Some(r) = self.recorder() {
            r.net(s, rtt);
        }
    }

    pub(crate) fn record_game_end(&self) {
        let (room, game) = {
            let mut now = lock(&self.recording);
            now.games += 1;
            (now.room.clone(), now.game.take())
        };
        if let Some(r) = room {
            r.sum_up();
        }
        if let Some(r) = game {
            r.sum_up();
            r.add("game-stop", json!({}));
            r.end(self.runtime.handle());
            self.tell_recorded();
        }
    }

    /// What the player says went wrong, with what was recorded.
    pub fn report(&self, text: &str) -> anyhow::Result<()> {
        let Some(r) = self.recorder() else {
            anyhow::bail!("the server does not record this any more");
        };
        r.sum_up();
        r.add("report", json!({"text": cut(text.trim())}));
        self.runtime.spawn(async move { r.flush().await });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(stage: Stage, waiting_for: &[&str]) -> Status {
        Status {
            stage,
            epoch: 1,
            ports: Default::default(),
            assigned: false,
            playing: vec![1],
            delay: Some(2),
            replayed: Some(3),
            waiting_for: waiting_for.iter().map(|s| (*s).to_owned()).collect(),
            note: None,
        }
    }

    #[test]
    fn speed_and_stalls_are_summed_up() {
        let mut s = Speed::default();
        assert!(s.sum().is_none());
        s.fps = vec![60.0, 50.0];
        s.size = (640, 480);
        let v = s.sum().unwrap();
        assert_eq!((v["fps"].as_f64(), v["fpsLowest"].as_f64()), (Some(55.0), Some(50.0)));
        assert_eq!(v["size"], "640×480");
        assert!(v.get("stalls").is_none());
        // Each sum starts from nothing.
        assert!(s.sum().is_none());
    }

    #[tokio::test]
    async fn sessions_say_what_matters_once() {
        let link = Arc::new(Link::nowhere());
        let r = Recorder::new(link, "key".into(), None, &tokio::runtime::Handle::current());
        let kinds = || lock(&r.waiting).iter().map(|w| w.kind).collect::<Vec<_>>();
        assert_eq!(kinds(), ["browser"]);
        r.net(&status(Stage::Playing, &[]), Some(20.4));
        r.net(&status(Stage::Stalled, &["Bob"]), None);
        r.net(&status(Stage::Playing, &[]), None);
        // (A stall is in the sum, not told each time.)
        assert_eq!(kinds(), ["browser", "game-state"]);
        r.sum_up();
        let sum = lock(&r.waiting).back().unwrap().data.clone();
        assert_eq!((sum["stalls"].as_u64(), &sum["waitingFor"]), (Some(1), &json!(["Bob"])));
        for _ in 0..5 {
            r.log("warning", "app", "the same");
        }
        assert_eq!(kinds().iter().filter(|k| **k == "warning").count(), 3);
        // Out of reach: kept, in order.
        let before = kinds();
        assert!(!r.flush().await);
        assert_eq!(kinds(), before);
        for _ in 0..2 * MAX_WAITING {
            r.add("note", json!({}));
        }
        assert_eq!(kinds().len(), MAX_WAITING);
    }
}
