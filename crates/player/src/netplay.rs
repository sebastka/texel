//! A room's game: its members run it in step, exchanging their controllers'
//! input, the web app's among them (`frontend/src/netplay.ts`, which this
//! follows: the messages and what each member computes must be the same).
//!
//! Each member sends its input for a frame a few frames ahead (its delay).
//! In lockstep, a frame runs once the inputs of all who hold a controller
//! are there. With rollback (but for the consoles whose states are too
//! heavy: the PlayStation 2, the Nintendo 64), it runs at once, inputs not
//! there yet predicted, and the machine goes back and runs again when one
//! turns out otherwise. Every so often the members compare a checksum of
//! their machines: one that drifted apart gets another's state.
//!
//! The session has no connection of its own: `In` comes from the room's,
//! `Out` goes to it. Nor a console: `Machine` is it.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::pads::Pad;

/// Controllers at most: one for each console linked; two otherwise.
pub const PORTS: usize = texel_cartridge::PORTS;
/// Who holds each controller: members' ids.
pub type Ports = [Vec<u8>; PORTS];

const EVERYONE: u8 = 255;

// Kinds of binary messages: after two bytes, whom it is to and from.
const INPUT: u8 = 1;
const SNAPSHOT: u8 = 2;
const CHECK: u8 = 3;
/// A member's last inputs, and its frame (datagrams).
const INPUTS: u8 = 4;
/// What a member's cartridge has saved, for the host to link its console.
const CARTRIDGE: u8 = 5;

/// Inputs in a datagram: one lost is in the next.
const BUNDLE: usize = 8;
/// The microphones' rate in inputs.
const SOUND_RATE: u32 = 16_000;
/// The channels of an input whose sound was left out (datagrams).
const LEFT_OUT: u8 = 0xff;
/// Before them, when someone holds the third or fourth controller: who does.
const MORE_PORTS: u8 = 0xfe;

const CHECK_EVERY: u32 = 120;
/// Frames whose inputs are kept, to run them again on another's state.
const HISTORY: u32 = 600;
const MAX_DELAY: u32 = 15;
/// So far behind the host, its state is asked for.
const TOO_FAR_BEHIND: u32 = 600;
/// Frames run on predictions at most, states kept, and the delay at most.
const MAX_ROLLBACK: u32 = 8;
const RING: u32 = MAX_ROLLBACK + 2;
const ROLLBACK_DELAY: u32 = 4;
/// The last frames run again are drawn at scale: they may be shown.
const DRAWN_AGAIN: u32 = 4;
/// Frames ahead of the others past which one is let go by, and frames
/// between two.
const LEAD: f64 = 1.5;
const IDLE_EVERY: u32 = 4;
/// The host's state is asked for so often until it comes, and sent to a
/// member at most so often.
const HELLO_EVERY: Duration = Duration::from_secs(4);
const RESYNC_EVERY: Duration = Duration::from_secs(5);
const ADAPT_EVERY: Duration = Duration::from_secs(2);
const NOTE_FOR: Duration = Duration::from_secs(10);
const STALLED_AFTER: Duration = Duration::from_millis(500);
/// A machine's state, or a card, at most, unpacked.
const MAX_STATE: u64 = 256 << 20;

/// The room as it is when the game's session starts.
#[derive(Clone, Debug)]
pub struct Room {
    pub me: u8,
    pub host: u8,
    pub epoch: u32,
    pub members: Vec<Member>,
    pub ports: Ports,
    /// The host handed the controllers out: no second one by itself.
    pub assigned: bool,
    pub view: Option<Half>,
    pub rollback: bool,
}

#[derive(Clone, Debug)]
pub struct Member {
    pub id: u8,
    pub name: String,
    /// Round trip to the server, in ms.
    pub rtt: Option<f64>,
}

/// A half of the screen: controller 1's, when it is split.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Half {
    Top,
    Bottom,
    Left,
    Right,
}

impl Half {
    fn other(self) -> Self {
        match self {
            Self::Top => Self::Bottom,
            Self::Bottom => Self::Top,
            Self::Left => Self::Right,
            Self::Right => Self::Left,
        }
    }
}

/// From the room.
pub enum In {
    Text(Value),
    /// A binary message, and when it came.
    Binary(Vec<u8>, Instant),
    /// This member's round trip to the server was so long, in ms.
    Rtt(f64),
    /// Host: who holds the controllers from now on.
    Ports(Ports),
    View(Option<Half>),
    /// Out of the room: a host plays on alone.
    Leave,
}

/// For the room.
#[derive(Debug)]
pub enum Out {
    Text(Value),
    Binary(Vec<u8>),
    /// By every way that may lose it.
    Datagram(Vec<u8>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Stage {
    /// Waiting for the host's state.
    Syncing,
    Playing,
    /// Waiting for someone's input.
    Stalled,
    Ended,
}

/// How the room's game goes, for the interface.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub stage: Stage,
    pub epoch: u32,
    pub ports: Ports,
    pub assigned: bool,
    /// Those who run it.
    pub playing: Vec<u8>,
    /// This member's delay, in frames.
    pub delay: Option<u32>,
    /// With rollback: frames run again lately.
    pub replayed: Option<u32>,
    pub waiting_for: Vec<String>,
    pub note: Option<String>,
}

/// The console, as a session runs it.
pub trait Machine {
    fn pal(&self) -> bool;
    fn hold(&mut self, port: usize, pad: Pad);
    fn press_analog(&mut self, port: usize);
    /// SingStar's microphones: interleaved, the first player's on the left.
    fn sing(&mut self, rate: u32, samples: &[i16]);
    /// A frame for real: seen and heard.
    fn frame(&mut self);
    /// A frame run again: neither.
    fn again(&mut self);
    fn checksum(&mut self) -> u32;
    fn save(&mut self) -> Result<Vec<u8>, String>;
    fn load(&mut self, state: &[u8]) -> Result<(), String>;
    /// A memory card's image (empty: none).
    fn card(&self, slot: usize) -> Vec<u8>;
    fn set_card(&mut self, slot: usize, image: Vec<u8>) -> Result<(), String>;
    /// Keeps the machine as it is in a slot, to go back to.
    fn keep(&mut self, slot: usize);
    /// Goes back: the drawing at scale is held from here.
    fn back(&mut self, slot: usize) -> Result<(), String>;
    fn kept_checksum(&self, slot: usize) -> Option<u32>;
    /// The frames from here may be shown.
    fn redraw(&mut self);
    /// The hold ends.
    fn release(&mut self);
    /// A state may not load yet: it has a member's cartridge, which is still
    /// being fetched here.
    fn may_lack(&self) -> bool {
        false
    }
}

/// A frame's input from a member.
#[derive(Clone, Debug, Default, PartialEq)]
struct Packet {
    pad: Pad,
    /// The Analog button was pressed.
    analog: bool,
    /// Who holds the controllers: the host's packets only.
    ports: Ports,
    /// Microphones: channels (1 or 2), samples.
    sound: Option<(u8, Vec<i16>)>,
    /// A datagram's copy, without its sound: the other one counts.
    partial: bool,
}

/// Big-endian, as JavaScript's `DataView` writes.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        let (a, b) = self.0.split_at_checked(n)?;
        self.0 = b;
        Some(a)
    }
    fn u8(&mut self) -> Option<u8> {
        self.bytes(1).map(|b| b[0])
    }
    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_be_bytes(self.bytes(2)?.try_into().ok()?))
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_be_bytes(self.bytes(4)?.try_into().ok()?))
    }

    /// A frame and its input.
    fn packet(&mut self) -> Option<(u32, Packet)> {
        let frame = self.u32()?;
        let mut p = Packet {
            pad: Pad {
                buttons: self.u16()?,
                axes: self.bytes(4)?.try_into().ok()?,
            },
            analog: self.u8()? == 1,
            ..Packet::default()
        };
        let mut ids = || {
            let n = self.u8()?;
            Some(self.bytes(n.into())?.to_vec())
        };
        p.ports = [ids()?, ids()?, Vec::new(), Vec::new()];
        let mut channels = self.u8()?;
        if channels == MORE_PORTS {
            for ids in &mut p.ports[2..] {
                let n = self.u8()?;
                *ids = self.bytes(n.into())?.to_vec();
            }
            channels = self.u8()?;
        }
        match channels {
            LEFT_OUT => p.partial = true,
            c @ (1 | 2) => {
                let n = self.u16()?;
                let b = self.bytes(usize::from(n) * 2)?;
                p.sound = Some((c, b.as_chunks().0.iter().map(|s| i16::from_le_bytes(*s)).collect()));
            }
            _ => {}
        }
        Some((frame, p))
    }
}

fn write_packet(w: &mut Vec<u8>, frame: u32, p: &Packet, sound: bool) {
    w.extend(frame.to_be_bytes());
    w.extend(p.pad.buttons.to_be_bytes());
    w.extend(p.pad.axes);
    w.push(p.analog.into());
    let (two, more) = p.ports.split_at(2);
    let mut write = |ids: &Vec<u8>| {
        w.push(ids.len() as u8);
        w.extend(ids);
    };
    two.iter().for_each(&mut write);
    if more.iter().any(|ids| !ids.is_empty()) {
        w.push(MORE_PORTS);
        for ids in more {
            w.push(ids.len() as u8);
            w.extend(ids);
        }
    }
    match &p.sound {
        None => w.push(0),
        Some(_) if !sound => w.push(LEFT_OUT),
        Some((channels, samples)) => {
            w.push(*channels);
            w.extend((samples.len() as u16).to_be_bytes());
            w.extend(samples.iter().flat_map(|s| s.to_le_bytes()));
        }
    }
}

fn header(to: u8, kind: u8, epoch: u32) -> Vec<u8> {
    vec![to, 0, kind, epoch as u8]
}

fn gzip(data: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut z = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    z.write_all(data)?;
    z.finish()
}

fn gunzip(data: &[u8]) -> std::io::Result<Vec<u8>> {
    if data.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    flate2::read::GzDecoder::new(data)
        .take(MAX_STATE)
        .read_to_end(&mut out)?;
    Ok(out)
}

fn owners(ports: &Ports) -> BTreeSet<u8> {
    ports.iter().flatten().copied().collect()
}

fn median(xs: &VecDeque<f64>) -> Option<f64> {
    let mut xs: Vec<f64> = xs.iter().copied().collect();
    xs.sort_by(f64::total_cmp);
    xs.get(xs.len() / 2).copied()
}

/// A member, as the session knows it.
struct Known {
    name: String,
    playing: bool,
    rtt: Option<f64>,
}

/// The inputs a frame ran with, and whose were predicted.
struct Used {
    set: BTreeMap<u8, Packet>,
    predicted: BTreeSet<u8>,
}

/// What `step` did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// A frame ran.
    Ran,
    /// It waits for someone.
    Waits,
    /// A frame was let go by, to fall back in step: it takes a frame's time.
    Idled,
}

pub struct Session {
    stage: Stage,
    me: u8,
    host: u8,
    epoch: u32,
    /// The epoch, for states still being packed.
    current: Arc<AtomicU32>,
    out: Arc<dyn Fn(Out) + Send + Sync>,
    /// Members who asked for the state before there was one, and when each
    /// was last sent it.
    askers: BTreeSet<u8>,
    sent_at: HashMap<u8, Instant>,
    /// The state being packed for each member: the next one goes after it.
    packing: HashMap<u8, JoinHandle<()>>,
    started: bool,
    frame: u32,
    next_send: u32,
    delay: u32,
    /// By frame, then member.
    inputs: BTreeMap<u32, BTreeMap<u8, Packet>>,
    history: BTreeMap<u32, BTreeMap<u8, Packet>>,
    latest_host: Option<u32>,
    members: BTreeMap<u8, Known>,
    /// Those of the frame just run; the host's, to send next.
    ports: Ports,
    wanted: Ports,
    assigned: bool,
    /// The controllers the game takes (those of consoles linked left out).
    pub pads: usize,
    /// Checksums by frame, then member.
    checks: BTreeMap<u32, HashMap<u8, u32>>,
    check_floor: u32,
    resync_asked: Option<Instant>,
    analog: bool,
    rtts: VecDeque<f64>,
    stalled_since: Option<Instant>,
    waiting_for: Vec<String>,
    note: Option<(String, Instant)>,
    view: Option<Half>,
    rollback: bool,
    used: BTreeMap<u32, Used>,
    /// The first frame run on a prediction still (or the one to run).
    frontier: u32,
    rollback_from: Option<u32>,
    last_real: HashMap<u8, (u32, Packet)>,
    /// Members' frames when they sent an input, and when it came.
    remote_frames: HashMap<u8, (u32, Instant)>,
    idled_at: u32,
    /// Checksums are sent before this frame.
    checked: u32,
    replayed: u32,
    replayed_lately: u32,
    sent: VecDeque<(u32, Packet)>,
    adapted: Instant,
    hello_at: Instant,
    /// Host: what members' cartridges have saved, by their consoles' ids,
    /// until they are linked.
    cartridges: HashMap<u32, Vec<u8>>,
    /// A state did not load, for want of a cartridge.
    lacking: bool,
    /// What this member holds now.
    pub input: Pad,
}

impl Session {
    /// The host runs the game from its machine as it is; the others ask it
    /// for its state. `lockstep`: whatever the room says (the consoles whose
    /// states are too heavy to keep each frame).
    pub fn new(room: Room, lockstep: bool, out: Arc<dyn Fn(Out) + Send + Sync>) -> Self {
        let now = Instant::now();
        let mut s = Self {
            stage: Stage::Syncing,
            me: room.me,
            host: room.host,
            epoch: room.epoch,
            current: Arc::new(AtomicU32::new(room.epoch)),
            out,
            askers: BTreeSet::new(),
            sent_at: HashMap::new(),
            packing: HashMap::new(),
            started: false,
            frame: 0,
            next_send: 0,
            delay: 1,
            inputs: BTreeMap::new(),
            history: BTreeMap::new(),
            latest_host: None,
            members: room
                .members
                .into_iter()
                .map(|m| {
                    let known = Known {
                        playing: m.id == room.host,
                        name: m.name,
                        rtt: m.rtt,
                    };
                    (m.id, known)
                })
                .collect(),
            wanted: room.ports.clone(),
            ports: room.ports,
            assigned: room.assigned,
            pads: 2,
            checks: BTreeMap::new(),
            check_floor: 0,
            resync_asked: None,
            analog: false,
            rtts: VecDeque::new(),
            stalled_since: None,
            waiting_for: Vec::new(),
            note: None,
            view: room.view,
            rollback: room.rollback && !lockstep,
            used: BTreeMap::new(),
            frontier: 0,
            rollback_from: None,
            last_real: HashMap::new(),
            remote_frames: HashMap::new(),
            idled_at: 0,
            checked: 0,
            replayed: 0,
            replayed_lately: 0,
            sent: VecDeque::new(),
            adapted: now,
            hello_at: now,
            cartridges: HashMap::new(),
            lacking: false,
            input: Pad::default(),
        };
        if s.is_host() {
            s.begin(0);
        } else {
            s.hello();
        }
        s
    }

    pub fn is_host(&self) -> bool {
        self.me == self.host
    }

    /// In step with the room.
    pub fn started(&self) -> bool {
        self.started
    }

    /// Nothing to run: a guest without the host's state, or whose room is
    /// gone. A host plays on alone.
    pub fn waiting(&self) -> bool {
        !self.started && (self.stage == Stage::Syncing || !self.is_host())
    }

    /// The room's game is over, or the room.
    pub fn ended(&self) -> bool {
        self.stage == Stage::Ended
    }

    /// Changes with the game and with the host.
    pub fn epoch(&self) -> u32 {
        self.epoch
    }

    /// The controllers this member holds.
    pub fn mine(&self) -> [bool; PORTS] {
        [0, 1, 2, 3].map(|p| self.started && self.ports[p].contains(&self.me))
    }

    /// Whether the game's controllers are held.
    fn all_held(&self) -> bool {
        self.wanted[..self.pads].iter().all(|ids| !ids.is_empty())
    }

    /// The controller a member has (the first, if several).
    pub fn port_of(&self, member: u8) -> Option<usize> {
        self.ports.iter().position(|ids| ids.contains(&member))
    }

    /// Host: the `k`th console is a member's, linked now: that member plays
    /// on it, and nowhere else. (The host keeps what it has.)
    pub fn linked(&mut self, k: usize, by: u8) {
        if by == self.host {
            return;
        }
        self.let_go(by);
        if let Some(ids) = self.wanted.get_mut(k) {
            *ids = vec![by];
        }
        self.assigned = self.all_held();
    }

    /// Host: the `k`th console went, and those after it moved up, with their
    /// players. (The last one's keeps its controller: a room has two.)
    pub fn unlinked(&mut self, k: usize, left: usize) {
        if left > 0 && k < PORTS {
            self.wanted[k..].rotate_left(1);
            self.wanted[PORTS - 1].clear();
        }
        self.wanted[2.max(left + 1)..].iter_mut().for_each(Vec::clear);
    }

    /// The other player's half, when the screen is split.
    pub fn hidden(&self) -> Option<Half> {
        let half = self.view.filter(|_| self.started)?;
        match self.mine() {
            [true, false, ..] => Some(half.other()),
            [false, true, ..] => Some(half),
            _ => None,
        }
    }

    /// Frames to run quickly, to catch up with the host.
    pub fn behind(&self) -> u32 {
        let Some(host) = self.latest_host.filter(|_| self.started) else {
            return 0;
        };
        let slack = if self.rollback {
            self.delay + MAX_ROLLBACK
        } else {
            MAX_DELAY + 2
        };
        host.saturating_sub(slack + self.frame)
    }

    pub fn press_analog(&mut self) {
        self.analog = true;
    }

    pub fn status(&self) -> Status {
        Status {
            stage: self.stage,
            epoch: self.epoch,
            ports: if self.is_host() {
                self.wanted.clone()
            } else {
                self.ports.clone()
            },
            assigned: self.assigned,
            playing: self
                .members
                .iter()
                .filter(|(_, m)| m.playing)
                .map(|(id, _)| *id)
                .collect(),
            delay: self.started.then_some(self.delay),
            replayed: (self.started && self.rollback).then_some(self.replayed_lately),
            waiting_for: self.waiting_for.clone(),
            note: self.note.as_ref().map(|n| n.0.clone()),
        }
    }

    fn send(&self, o: Out) {
        (self.out)(o);
    }

    fn name(&self, id: u8) -> String {
        self.members
            .get(&id)
            .map_or_else(|| format!("Player {id}"), |m| m.name.clone())
    }

    fn plays(&self, id: u8) -> bool {
        self.members.get(&id).is_some_and(|m| m.playing)
    }

    fn say(&mut self, text: String) {
        self.note = Some((text, Instant::now()));
    }

    /// Out of the room.
    fn close(&mut self) {
        self.started = false;
        self.stage = Stage::Ended;
        self.waiting_for.clear();
        self.note = None;
        // States being packed go nowhere.
        self.current.store(u32::MAX, Ordering::Relaxed);
    }

    /// Called often, whether frames run or not.
    pub fn tick(&mut self) {
        if self.stage == Stage::Ended {
            return;
        }
        if self.adapted.elapsed() >= ADAPT_EVERY {
            self.adapted = Instant::now();
            self.replayed_lately = std::mem::take(&mut self.replayed);
        }
        if self.waiting() && self.hello_at.elapsed() >= HELLO_EVERY {
            self.hello();
        }
        if self.note.as_ref().is_some_and(|n| n.1.elapsed() >= NOTE_FOR) {
            self.note = None;
        }
    }

    /// This member's delay, from the round trips to the server: an input
    /// goes through it to the slowest other.
    fn adapt(&mut self, frame_ms: f64) {
        let Some(mine) = median(&self.rtts) else { return };
        let others = self.members.iter().filter(|(id, _)| **id != self.me);
        let slowest = others.map(|(_, m)| m.rtt.unwrap_or(mine)).reduce(f64::max);
        let delay = slowest.map_or(1, |s| (f64::midpoint(mine, s) / frame_ms).ceil() as u32 + 1);
        self.delay = delay.clamp(1, if self.rollback { ROLLBACK_DELAY } else { MAX_DELAY });
    }

    fn new_epoch(&mut self, epoch: u32) {
        self.epoch = epoch;
        self.current.store(epoch, Ordering::Relaxed);
        self.started = false;
        self.inputs.clear();
        self.history.clear();
        self.used.clear();
        self.sent.clear();
        self.last_real.clear();
        self.remote_frames.clear();
        self.rollback_from = None;
        self.checks.clear();
        self.check_floor = 0;
        self.latest_host = None;
        self.stalled_since = None;
        self.waiting_for.clear();
        self.resync_asked = None;
        self.askers.clear();
        self.sent_at.clear();
        self.cartridges.clear();
        for (id, m) in &mut self.members {
            m.playing = *id == self.host;
        }
    }

    /// Host: in step with the room from `frame`. (Those who asked for the
    /// state get it at the next `step`, which has the machine.)
    fn begin(&mut self, frame: u32) {
        self.started = true;
        self.frame = frame;
        self.next_send = frame;
        self.check_floor = frame;
        self.frontier = frame;
        self.rollback_from = None;
        self.checked = frame;
        self.idled_at = frame;
        if let Some(m) = self.members.get_mut(&self.me) {
            m.playing = true;
        }
        self.stage = Stage::Playing;
        self.note = None;
    }

    /// A guest asks the host for its state.
    fn hello(&mut self) {
        self.hello_at = Instant::now();
        self.send(Out::Text(
            json!({"type": "hello", "to": self.host, "epoch": self.epoch}),
        ));
        self.stage = Stage::Syncing;
    }

    pub fn receive(&mut self, msg: In, machine: &mut impl Machine) -> Result<(), String> {
        if self.stage == Stage::Ended {
            return Ok(());
        }
        match msg {
            In::Text(v) => self.text(&v, machine),
            In::Binary(b, at) => return self.binary(&b, at, machine),
            In::Rtt(ms) => {
                self.rtts.push_back(ms);
                if self.rtts.len() > 10 {
                    self.rtts.pop_front();
                }
                self.adapt(frame_ms(machine));
            }
            In::Ports(p) => {
                if self.is_host() {
                    self.wanted = p;
                    self.assigned = true;
                }
            }
            In::View(v) => self.view = v,
            In::Leave => self.close(),
        }
        Ok(())
    }

    /// Lets go of a member's controllers.
    fn let_go(&mut self, id: u8) {
        // (They may come back at once, for a state of their own.)
        self.sent_at.remove(&id);
        if self.is_host() {
            for ids in &mut self.wanted {
                if ids.contains(&id) {
                    ids.retain(|x| *x != id);
                    // Freed, not kept free by the host: for who comes next.
                    self.assigned = false;
                }
            }
        }
    }

    fn text(&mut self, msg: &Value, machine: &mut impl Machine) {
        let number = |k: &str| msg.get(k).and_then(Value::as_u64);
        let id = |k: &str| number(k).and_then(|n| u8::try_from(n).ok());
        let kind = msg.get("type").and_then(Value::as_str).unwrap_or_default();
        // Requests of another epoch are about what is gone.
        if matches!(kind, "hello" | "resync" | "playing" | "idle") && number("epoch") != Some(self.epoch.into()) {
            return;
        }
        match (kind, id("from")) {
            // Another game, or none; or no room any more.
            ("game" | "closed", _) => self.close(),
            // The host left: another member goes on.
            ("host", _) => {
                let (Some(host), Some(epoch)) = (id("id"), number("epoch")) else {
                    return;
                };
                let ran = self.started;
                self.host = host;
                self.new_epoch(epoch as u32);
                if !self.is_host() {
                    self.hello();
                } else if ran {
                    let members = &self.members;
                    self.wanted = self.ports.clone().map(|mut ids| {
                        ids.retain(|x| members.contains_key(x));
                        ids
                    });
                    self.assigned = self.all_held();
                    if self.wanted.iter().all(Vec::is_empty) {
                        self.wanted[0] = vec![self.me];
                    }
                    self.begin(self.frame);
                } else {
                    // Nothing to go on from.
                    self.close();
                }
            }
            ("joined", _) => {
                if let Some(i) = id("id") {
                    let name = msg.get("name").and_then(Value::as_str).unwrap_or_default().to_owned();
                    let known = Known {
                        name,
                        playing: false,
                        rtt: None,
                    };
                    self.members.insert(i, known);
                }
            }
            ("left", _) => {
                if let Some(i) = id("id") {
                    self.members.remove(&i);
                    self.askers.remove(&i);
                    self.let_go(i);
                }
            }
            // Out of the game, not of the room: not waited for.
            ("idle", Some(from)) => {
                if let Some(m) = self.members.get_mut(&from) {
                    m.playing = false;
                }
                self.let_go(from);
            }
            ("hello", Some(from)) if self.is_host() => {
                if !self.started {
                    self.askers.insert(from);
                } else if self.sent_at.get(&from).is_none_or(|t| t.elapsed() > HELLO_EVERY) {
                    self.send_state(from, machine);
                }
            }
            ("resync", Some(from)) if self.started => {
                self.send_state(from, machine);
                let why = if msg.get("reason").and_then(Value::as_str) == Some("behind") {
                    "was far behind"
                } else {
                    "drifted apart"
                };
                self.say(format!("{} {why}: sent them the game's state.", self.name(from)));
            }
            ("playing", Some(from)) => {
                if let Some(m) = self.members.get_mut(&from) {
                    m.playing = true;
                }
                // The first to arrive gets the second controller, or the
                // one whose holder left.
                let held = self.wanted.iter().any(|ids| ids.contains(&from));
                if self.is_host()
                    && !self.assigned
                    && !held
                    && let Some(free) = [1, 0, 2, 3]
                        .into_iter()
                        .take(self.pads)
                        .find(|p| self.wanted[*p].is_empty())
                {
                    self.wanted[free] = vec![from];
                    self.assigned = self.all_held();
                }
            }
            ("view", Some(from)) if from == self.host => {
                self.view = msg.get("view").and_then(|v| Half::deserialize(v).ok());
            }
            ("rtt", Some(from)) => {
                if let Some(m) = self.members.get_mut(&from) {
                    m.rtt = msg.get("ms").and_then(Value::as_f64);
                }
            }
            _ => {}
        }
    }

    /// Sends the machine's state between two frames, its last frame every
    /// input of which is known, with the inputs known since.
    fn send_state(&mut self, to: u8, machine: &mut impl Machine) {
        if !self.started {
            return;
        }
        self.sent_at.insert(to, Instant::now());
        let mut frame = self.frame;
        let state = if self.rollback && self.frontier < frame && frame - self.frontier < RING {
            frame = self.frontier;
            // (Not gone back: nothing to run again.)
            machine.back(slot(frame)).and_then(|()| {
                let state = machine.save();
                self.again(machine, frame);
                state
            })
        } else {
            machine.save()
        };
        let state = match state {
            Ok(s) => s,
            Err(e) => {
                tracing::error!(error = e, "a state for the room");
                return;
            }
        };
        let cards = [0, 1].map(|s| machine.card(s));
        let mut w = header(to, SNAPSHOT, self.epoch);
        w.extend(frame.to_be_bytes());
        let pending: Vec<_> = self
            .inputs
            .range(frame..)
            .flat_map(|(f, set)| set.iter().map(move |(id, p)| (*id, *f, p)))
            .collect();
        w.extend((pending.len() as u16).to_be_bytes());
        for (id, f, p) in pending {
            w.push(id);
            write_packet(&mut w, f, p, true);
        }
        let players: Vec<u8> = self
            .members
            .iter()
            .filter(|(_, m)| m.playing)
            .map(|(id, _)| *id)
            .collect();
        w.push(players.len() as u8);
        w.extend(players);
        // Packed while the game goes on.
        let (out, current, epoch) = (self.out.clone(), self.current.clone(), self.epoch);
        let before = self.packing.remove(&to);
        let work = move || {
            let [a, b] = &cards;
            for part in [&state, a, b] {
                let packed = if part.is_empty() { Ok(Vec::new()) } else { gzip(part) };
                match packed {
                    Ok(z) => {
                        w.extend((z.len() as u32).to_be_bytes());
                        w.extend(z);
                    }
                    Err(e) => return tracing::error!(error = %e, "packing a state for the room"),
                }
            }
            if let Some(before) = before {
                _ = before.join();
            }
            if current.load(Ordering::Relaxed) == epoch {
                out(Out::Binary(w));
            }
        };
        match std::thread::Builder::new().name("room state".into()).spawn(work) {
            Ok(thread) => _ = self.packing.insert(to, thread),
            Err(e) => tracing::error!(error = %e, "a state for the room"),
        }
    }

    fn store(&mut self, id: u8, frame: u32, p: Packet) {
        if id == self.host {
            self.latest_host = self.latest_host.max(Some(frame));
        }
        if self.last_real.get(&id).is_none_or(|(f, _)| frame > *f) {
            self.last_real.insert(id, (frame, p.clone()));
        }
        self.inputs.entry(frame).or_default().entry(id).or_insert(p);
    }

    fn binary(&mut self, data: &[u8], at: Instant, machine: &mut impl Machine) -> Result<(), String> {
        let mut r = Reader(data);
        let (Some(_), Some(from), Some(kind), Some(epoch)) = (r.u8(), r.u8(), r.u8(), r.u8()) else {
            return Ok(());
        };
        if epoch != self.epoch as u8 {
            return Ok(());
        }
        match kind {
            INPUT => {
                if let Some((frame, p)) = r.packet() {
                    let sender = r.u32().map(|f| (f, at));
                    self.input_came(from, frame, p, sender);
                }
            }
            INPUTS => {
                let (Some(theirs), Some(count)) = (r.u32(), r.u8()) else {
                    return Ok(());
                };
                for k in 0..count {
                    let Some((frame, p)) = r.packet() else { break };
                    self.input_came(from, frame, p, (k + 1 == count).then_some((theirs, at)));
                }
            }
            CHECK => {
                if let (Some(frame), Some(sum)) = (r.u32(), r.u32()) {
                    self.check(frame, from, sum);
                }
            }
            SNAPSHOT => return self.load(r, machine),
            CARTRIDGE if self.is_host() => {
                let Some(id) = r.u32() else { return Ok(()) };
                // (Empty: it saved nothing.)
                match gunzip(r.0) {
                    Ok(save) => _ = self.cartridges.insert(id, save),
                    Err(e) => tracing::warn!(error = %e, "a member's cartridge came damaged"),
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// An input: by each way it comes, the first counts. `sender`: its
    /// member's frame then.
    fn input_came(&mut self, from: u8, frame: u32, p: Packet, sender: Option<(u32, Instant)>) {
        if p.partial || from == self.me {
            return;
        }
        if self.rollback {
            if let Some(s) = sender
                && self.remote_frames.get(&from).is_none_or(|l| s.0 >= l.0)
            {
                self.remote_frames.insert(from, s);
            }
            self.late(from, frame, p);
        } else if !self.started || frame >= self.frame {
            self.store(from, frame, p);
        }
        if from == self.host && self.started && frame > self.frame + TOO_FAR_BEHIND {
            self.ask_for_state(self.host, "behind");
        }
    }

    /// With rollback, an input maybe for a frame run already.
    fn late(&mut self, id: u8, frame: u32, p: Packet) {
        if self.started && frame + HISTORY < self.frame {
            return;
        }
        let same = |used: &Used| used.set.get(&id) == Some(&p);
        let ran = self.started && frame < self.frame;
        let wrong = match self.used.get_mut(&frame).filter(|u| ran && u.predicted.contains(&id)) {
            Some(u) if same(u) => {
                u.predicted.remove(&id);
                false
            }
            Some(_) => true,
            None => false,
        };
        self.store(id, frame, p);
        if wrong {
            if frame + RING <= self.frame {
                self.ask_for_state(self.authority(frame), "drift");
            } else {
                self.rollback_from = Some(self.rollback_from.map_or(frame, |f| f.min(frame)));
            }
        }
    }

    /// A member's input at a frame, or its prediction: the last one again,
    /// without a press of Analog.
    fn predict(&self, id: u8, ports: &Ports) -> Packet {
        self.last_real.get(&id).map_or_else(
            || Packet {
                ports: ports.clone(),
                ..Packet::default()
            },
            |(_, p)| Packet {
                analog: false,
                ..p.clone()
            },
        )
    }

    /// What frame `f` runs with, known or predicted.
    fn inputs_for(&self, f: u32) -> Used {
        let mut set = self.inputs.get(&f).cloned().unwrap_or_default();
        let mut predicted = BTreeSet::new();
        let host = set.entry(self.host).or_insert_with(|| {
            predicted.insert(self.host);
            self.predict(self.host, &self.ports)
        });
        let ports = host.ports.clone();
        for id in owners(&ports) {
            if !set.contains_key(&id) && self.plays(id) {
                set.insert(id, self.predict(id, &ports));
                predicted.insert(id);
            }
        }
        Used { set, predicted }
    }

    fn run_at(&mut self, machine: &mut impl Machine, f: u32, live: bool) {
        let used = self.inputs_for(f);
        self.apply(machine, &used.set);
        self.used.insert(f, used);
        if live {
            machine.frame();
        } else {
            machine.again();
        }
    }

    /// Runs the frames from `from` to the current one again, the machine
    /// being at `from`'s start.
    fn again(&mut self, machine: &mut impl Machine, from: u32) {
        for f in from..self.frame {
            if f > from {
                machine.keep(slot(f));
            }
            if f + DRAWN_AGAIN >= self.frame {
                machine.redraw();
            }
            self.run_at(machine, f, false);
        }
        machine.release();
    }

    /// Past the frames whose inputs are all known. Who is gone is not
    /// waited for: its predictions stand.
    fn advance_frontier(&mut self) {
        while self.frontier < self.frame {
            if let Some(u) = self.used.get_mut(&self.frontier) {
                let (host, members) = (self.host, &self.members);
                u.predicted
                    .retain(|id| *id == host || members.get(id).is_some_and(|m| m.playing));
                if !u.predicted.is_empty() {
                    break;
                }
            }
            self.frontier += 1;
        }
    }

    /// Ahead of the players, by what is known of their frames.
    fn should_idle(&mut self, frame_ms: f64) -> bool {
        if self.frame - self.idled_at < IDLE_EVERY {
            return false;
        }
        let mine = median(&self.rtts).unwrap_or(0.0);
        let mut players = owners(&self.ports);
        players.insert(self.host);
        let lead = players
            .into_iter()
            .filter(|id| *id != self.me)
            .filter_map(|id| {
                let m = self.members.get(&id).filter(|m| m.playing)?;
                let (frame, at) = self.remote_frames.get(&id)?;
                let one_way = f64::midpoint(mine, m.rtt.unwrap_or(mine));
                let since = at.elapsed().as_secs_f64() * 1000.0 + one_way;
                Some(f64::from(self.frame) - (f64::from(*frame) + since / frame_ms))
            })
            .reduce(f64::max);
        if lead.is_none_or(|l| l < LEAD) {
            return false;
        }
        self.idled_at = self.frame;
        true
    }

    fn send_check(&mut self, frame: u32, sum: u32) {
        let mut w = header(EVERYONE, CHECK, self.epoch);
        w.extend(frame.to_be_bytes());
        w.extend(sum.to_be_bytes());
        self.send(Out::Binary(w));
        self.check(frame, self.me, sum);
    }

    /// The checksums of the states that are final now.
    fn send_checks(&mut self, machine: &impl Machine, f: u32) {
        let up_to = self.frontier.min(f);
        for k in self.checked.max((f + 1).saturating_sub(RING))..=up_to {
            if k % CHECK_EVERY == 0
                && let Some(sum) = machine.kept_checksum(slot(k))
            {
                self.send_check(k, sum);
            }
        }
        self.checked = self.checked.max(up_to + 1);
    }

    fn ask_for_state(&mut self, to: u8, reason: &str) {
        if self.resync_asked.is_some_and(|t| t.elapsed() < RESYNC_EVERY) {
            return;
        }
        self.resync_asked = Some(Instant::now());
        self.send(Out::Text(
            json!({"type": "resync", "to": to, "reason": reason, "epoch": self.epoch}),
        ));
    }

    /// Another member's state: to start from, or to be in step again.
    fn load(&mut self, mut r: Reader<'_>, machine: &mut impl Machine) -> Result<(), String> {
        let mut read = || {
            let frame = r.u32()?;
            let count = r.u16()?;
            let mut pending = Vec::new();
            for _ in 0..count {
                let id = r.u8()?;
                let (f, p) = r.packet()?;
                pending.push((id, f, p));
            }
            let n = r.u8()?;
            let players = r.bytes(n.into())?.to_vec();
            let mut parts = [&[][..]; 3];
            for part in &mut parts {
                let n = r.u32()?;
                *part = r.bytes(n as usize)?;
            }
            Some((frame, pending, players, parts))
        };
        let Some((frame, pending, players, parts)) = read() else {
            tracing::warn!("a damaged state from the room");
            return Ok(());
        };
        let unpack = |z: &[u8]| gunzip(z).map_err(|e| format!("a damaged state from the room: {e}"));
        let [state, a, b] = [unpack(parts[0])?, unpack(parts[1])?, unpack(parts[2])?];
        // The cards first: the state says where the console was with them.
        for (slot, image) in [a, b].into_iter().enumerate() {
            if !image.is_empty() {
                machine.set_card(slot, image)?;
            }
        }
        if let Err(e) = machine.load(&state) {
            if !machine.may_lack() {
                return Err(e);
            }
            tracing::info!(error = e, "the room's state waits for a cartridge");
            self.lacking = true;
            self.resync_asked = None;
            return Ok(());
        }
        self.lacking = false;
        for (id, f, p) in pending {
            self.store(id, f, p);
        }
        for (id, m) in &mut self.members {
            m.playing = *id == self.me || players.contains(id);
        }
        self.checks.clear();
        self.check_floor = frame;
        self.resync_asked = None;
        self.used.clear();
        self.rollback_from = None;
        self.frontier = frame;
        self.checked = frame;
        if !self.started {
            self.frame = frame;
            self.next_send = frame;
            self.idled_at = frame;
            self.started = true;
            self.inputs = self.inputs.split_off(&frame);
            self.send(Out::Text(json!({"type": "playing", "epoch": self.epoch})));
            self.stage = Stage::Playing;
            self.note = None;
            return Ok(());
        }
        if self.rollback {
            if frame < self.frame {
                machine.keep(slot(frame));
                let from = frame;
                self.replayed += self.frame - from;
                self.again(machine, from);
            } else {
                self.frame = frame;
            }
            self.next_send = self.next_send.max(self.frame);
        } else {
            // Ahead of it: the frames run already, on it.
            for f in frame..self.frame {
                let Some(set) = self.history.remove(&f) else { break };
                self.apply(machine, &set);
                machine.again();
                self.history.insert(f, set);
            }
            if self.frame < frame {
                self.inputs = self.inputs.split_off(&frame);
                self.frame = frame;
            }
        }
        self.say(format!("Got the game's state again, at frame {frame}."));
        Ok(())
    }

    /// What the cartridge of this member's console has saved, for the host to
    /// link it.
    pub fn bring(&mut self, id: u32, save: Vec<u8>) {
        if self.is_host() {
            self.cartridges.insert(id, save);
            return;
        }
        match gzip(&save) {
            Ok(z) => {
                let mut w = header(self.host, CARTRIDGE, self.epoch);
                w.extend(id.to_be_bytes());
                w.extend(z);
                self.send(Out::Binary(w));
            }
            Err(e) => tracing::error!(error = %e, "packing a cartridge's save"),
        }
    }

    /// Host: what a member brought for its console, once.
    pub fn brought(&mut self, id: u32) -> Option<Vec<u8>> {
        self.cartridges.remove(&id)
    }

    /// The member's cartridge is here now: a state that needed it is asked
    /// for again.
    pub fn no_longer_lacks(&mut self) {
        if !std::mem::take(&mut self.lacking) {
            return;
        }
        if self.started {
            self.ask_for_state(self.host, "behind");
        } else {
            self.hello();
        }
    }

    /// Host: changes the machine otherwise than by the controllers (a console
    /// linked), and gives everyone the result. With rollback, at the
    /// last frame every input of which is known: nobody goes back before it.
    pub fn change<M: Machine>(&mut self, machine: &mut M, what: impl FnOnce(&mut M)) {
        if !self.started || !self.is_host() {
            return;
        }
        let from = self.frontier;
        if self.rollback && from < self.frame && self.frame - from < RING {
            if let Err(e) = machine.back(slot(from)) {
                tracing::error!(error = e, "the consoles linked could not be changed");
                return;
            }
            what(machine);
            machine.keep(slot(from));
            self.again(machine, from);
        } else {
            what(machine);
        }
        let others: Vec<u8> = self
            .members
            .iter()
            // (Also those sent a state that do not run it yet: it is older.)
            .filter(|(id, m)| **id != self.me && (m.playing || self.sent_at.contains_key(id)))
            .map(|(id, _)| *id)
            .collect();
        for id in others {
            self.send_state(id, machine);
        }
    }

    /// Runs the next frame, if it can run.
    pub fn step(&mut self, machine: &mut impl Machine) -> Step {
        if !self.started {
            return Step::Waits;
        }
        for id in std::mem::take(&mut self.askers) {
            self.send_state(id, machine);
        }
        let f = self.frame;
        self.send_inputs(f);
        if self.rollback {
            return self.step_rollback(machine, f);
        }
        let missing: Vec<u8> = match self.inputs.get(&f).and_then(|s| Some((s, s.get(&self.host)?))) {
            // Who left sends nothing more: idle.
            Some((set, host)) => owners(&host.ports)
                .into_iter()
                .filter(|id| !set.contains_key(id) && self.plays(*id))
                .collect(),
            None => vec![self.host],
        };
        if !missing.is_empty() {
            self.stall(&missing);
            return Step::Waits;
        }
        self.unstall();
        let Some(set) = self.inputs.remove(&f) else {
            return Step::Waits;
        };
        self.apply(machine, &set);
        self.history.insert(f, set);
        if let Some(old) = f.checked_sub(HISTORY) {
            self.history.remove(&old);
        }
        machine.frame();
        self.frame = f + 1;
        if f.is_multiple_of(CHECK_EVERY) {
            let sum = machine.checksum();
            self.send_check(f, sum);
        }
        Step::Ran
    }

    fn stall(&mut self, missing: &[u8]) {
        let since = *self.stalled_since.get_or_insert_with(Instant::now);
        if since.elapsed() > STALLED_AFTER && self.stage == Stage::Playing {
            self.waiting_for = missing.iter().map(|id| self.name(*id)).collect();
            self.stage = Stage::Stalled;
        }
    }

    fn unstall(&mut self) {
        self.stalled_since = None;
        if self.stage == Stage::Stalled {
            self.waiting_for.clear();
            self.stage = Stage::Playing;
        }
    }

    fn step_rollback(&mut self, machine: &mut impl Machine, f: u32) -> Step {
        if let Some(from) = self.rollback_from.take() {
            match machine.back(slot(from)) {
                Ok(()) => {
                    self.replayed += f - from;
                    self.again(machine, from);
                }
                Err(e) => {
                    tracing::warn!(error = e, "going back failed");
                    machine.release();
                    self.ask_for_state(self.authority(from), "drift");
                }
            }
        }
        self.advance_frontier();
        if f - self.frontier >= MAX_ROLLBACK {
            let missing: Vec<u8> = self
                .used
                .get(&self.frontier)
                .map(|u| u.predicted.iter().copied().collect())
                .unwrap_or_default();
            self.stall(&missing);
            return Step::Waits;
        }
        self.unstall();
        if self.should_idle(frame_ms(machine)) {
            return Step::Idled;
        }
        machine.keep(slot(f));
        self.send_checks(machine, f);
        self.run_at(machine, f, true);
        self.frame = f + 1;
        self.advance_frontier();
        if let Some(old) = f.checked_sub(HISTORY) {
            self.inputs.remove(&old);
        }
        if let Some(old) = f.checked_sub(RING) {
            self.used.remove(&old);
        }
        Step::Ran
    }

    /// The host's word on who holds the controllers: only those who run the
    /// game. One still getting the state would hold it, in its own machine,
    /// for frames the others ran without it.
    fn given(&self) -> Ports {
        if !self.is_host() {
            return Ports::default();
        }
        self.wanted.clone().map(|mut ids| {
            ids.retain(|id| self.plays(*id));
            ids
        })
    }

    /// Sends this member's input for the frames up to its delay from `f`.
    fn send_inputs(&mut self, f: u32) {
        let mut news = false;
        while self.next_send <= f + self.delay {
            let p = Packet {
                pad: self.input,
                analog: std::mem::take(&mut self.analog),
                ports: self.given(),
                sound: None,
                partial: false,
            };
            let mut w = header(EVERYONE, INPUT, self.epoch);
            write_packet(&mut w, self.next_send, &p, true);
            if self.rollback {
                w.extend(f.to_be_bytes());
            }
            self.send(Out::Binary(w));
            self.store(self.me, self.next_send, p.clone());
            self.sent.push_back((self.next_send, p));
            if self.sent.len() > BUNDLE {
                self.sent.pop_front();
            }
            self.next_send += 1;
            news = true;
        }
        if news {
            let mut w = header(EVERYONE, INPUTS, self.epoch);
            w.extend(f.to_be_bytes());
            w.push(self.sent.len() as u8);
            for (frame, p) in &self.sent {
                write_packet(&mut w, *frame, p, false);
            }
            self.send(Out::Datagram(w));
        }
    }

    /// Sets the controllers from what their holders hold.
    fn apply(&mut self, machine: &mut impl Machine, set: &BTreeMap<u8, Packet>) {
        let Some(host) = set.get(&self.host) else { return };
        if host.ports != self.ports {
            self.ports.clone_from(&host.ports);
        }
        for (port, ids) in host.ports.iter().enumerate() {
            let held = || ids.iter().filter_map(|id| set.get(id));
            // A shared one: any button, the stick pushed furthest.
            let pad = held().fold(Pad::default(), |pad, p| pad.with(p.pad));
            machine.hold(port, pad);
            if held().any(|p| p.analog) {
                machine.press_analog(port);
            }
        }
        if let Some(sung) = sung(set, &host.ports) {
            machine.sing(SOUND_RATE, &sung);
        }
    }

    /// Whose state is the room's at a frame: the host's when it holds a
    /// controller, else the first holder's.
    fn authority(&self, frame: u32) -> u8 {
        let set = if self.rollback {
            self.used.get(&frame).map(|u| &u.set)
        } else {
            self.history.get(&frame)
        };
        let ports = set.and_then(|s| s.get(&self.host)).map_or(&self.ports, |p| &p.ports);
        let mut holders = ports.iter().flatten().filter(|id| self.plays(**id));
        if holders.clone().any(|id| *id == self.host) {
            return self.host;
        }
        holders.next().copied().unwrap_or(self.host)
    }

    fn check(&mut self, frame: u32, id: u8, sum: u32) {
        if frame < self.check_floor {
            return;
        }
        self.checks.entry(frame).or_default().insert(id, sum);
        self.checks = self.checks.split_off(&frame.saturating_sub(4 * CHECK_EVERY));
        let authority = self.authority(frame);
        let sums = &self.checks[&frame];
        if authority == self.me {
            return;
        }
        if let (Some(mine), Some(theirs)) = (sums.get(&self.me), sums.get(&authority))
            && mine != theirs
        {
            tracing::warn!(frame, "drifted apart from the room");
            self.say(format!(
                "Drifted apart from {} at frame {frame}: asking for their state.",
                self.name(authority)
            ));
            self.ask_for_state(authority, "drift");
        }
    }
}

fn slot(frame: u32) -> usize {
    (frame % RING) as usize
}

fn frame_ms(machine: &impl Machine) -> f64 {
    1000.0 / if machine.pal() { 50.0 } else { 60.0 }
}

/// A frame's singing, interleaved: the first controller's holders on the
/// left, the second's on the right; who holds both sings its own two.
fn sung(set: &BTreeMap<u8, Packet>, ports: &Ports) -> Option<Vec<i16>> {
    let mut sides: [Vec<Vec<i16>>; 2] = Default::default();
    for (side, ids) in ports[..2].iter().enumerate() {
        for id in ids {
            let Some((channels, samples)) = set.get(id).and_then(|p| p.sound.as_ref()) else {
                continue;
            };
            let both = ports[..2].iter().all(|p| p.contains(id));
            sides[side].push(if *channels == 1 {
                samples.clone()
            } else {
                let pair = samples.as_chunks::<2>().0;
                pair.iter()
                    .map(|p| {
                        if both {
                            p[side]
                        } else {
                            ((i32::from(p[0]) + i32::from(p[1])) >> 1) as i16
                        }
                    })
                    .collect()
            });
        }
    }
    let frames = sides.iter().flatten().map(Vec::len).max().filter(|n| *n > 0)?;
    let mut out = vec![0i16; frames * 2];
    for (side, parts) in sides.iter().enumerate() {
        for part in parts {
            for (i, s) in part.iter().enumerate() {
                out[2 * i + side] = out[2 * i + side].saturating_add(*s);
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests;
