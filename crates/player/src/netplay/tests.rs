use std::sync::Mutex;

use super::*;

/// A console whose memory depends on every input it ever had.
#[derive(Clone, Default)]
struct Toy {
    memory: u64,
    kept: HashMap<usize, u64>,
    cards: [Vec<u8>; 2],
    sung: Vec<i16>,
    ran: u32,
    /// States do not load yet.
    lacks: bool,
}

impl Toy {
    fn eat(&mut self, v: u64) {
        self.memory = (self.memory.rotate_left(7) ^ v).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    }
}

impl Machine for Toy {
    fn pal(&self) -> bool {
        false
    }
    fn hold(&mut self, port: usize, pad: Pad) {
        self.eat(port as u64 ^ u64::from(pad.buttons) << 8 ^ u64::from(u32::from_le_bytes(pad.axes)) << 24);
    }
    fn press_analog(&mut self, port: usize) {
        self.eat(77 + port as u64);
    }
    fn sing(&mut self, _: u32, samples: &[i16]) {
        self.sung = samples.to_vec();
        samples.iter().for_each(|s| self.eat(*s as u64));
    }
    fn frame(&mut self) {
        self.eat(1);
        self.ran += 1;
    }
    fn again(&mut self) {
        self.eat(1);
    }
    fn checksum(&mut self) -> u32 {
        self.memory as u32
    }
    fn save(&mut self) -> Result<Vec<u8>, String> {
        Ok(self.memory.to_le_bytes().to_vec())
    }
    fn may_lack(&self) -> bool {
        self.lacks
    }
    fn load(&mut self, state: &[u8]) -> Result<(), String> {
        if self.lacks {
            return Err("no cartridge".into());
        }
        self.memory = u64::from_le_bytes(state.try_into().map_err(|_| "a bad state")?);
        Ok(())
    }
    fn card(&self, slot: usize) -> Vec<u8> {
        self.cards[slot].clone()
    }
    fn set_card(&mut self, slot: usize, image: Vec<u8>) -> Result<(), String> {
        self.cards[slot] = image;
        Ok(())
    }
    fn keep(&mut self, slot: usize) {
        self.kept.insert(slot, self.memory);
    }
    fn back(&mut self, slot: usize) -> Result<(), String> {
        self.memory = *self.kept.get(&slot).ok_or("nothing kept")?;
        Ok(())
    }
    fn kept_checksum(&self, slot: usize) -> Option<u32> {
        self.kept.get(&slot).map(|m| *m as u32)
    }
    fn redraw(&mut self) {}
    fn release(&mut self) {}
}

type Sent = Arc<Mutex<Vec<(u8, Out)>>>;

struct Player {
    id: u8,
    session: Session,
    toy: Toy,
}

/// A room, its messages relayed as the server does, each some rounds late.
struct Net {
    sent: Sent,
    /// When, to whom.
    late: Vec<(u32, u8, Result<Value, Vec<u8>>)>,
    players: Vec<Player>,
    round: u32,
    seed: u32,
}

/// Who holds the first controllers; nobody the others.
fn held(first: &[&[u8]]) -> Ports {
    let mut ports = Ports::default();
    for (ids, held) in ports.iter_mut().zip(first) {
        *ids = held.to_vec();
    }
    ports
}

fn member(id: u8) -> Member {
    Member {
        id,
        name: format!("P{id}"),
        rtt: Some(160.0),
    }
}

fn room(me: u8, members: u8, rollback: bool) -> Room {
    Room {
        me,
        host: 0,
        epoch: 3,
        members: (0..members).map(member).collect(),
        ports: held(&[&[0]]),
        assigned: false,
        view: None,
        rollback,
    }
}

impl Net {
    fn new() -> Self {
        Self {
            sent: Sent::default(),
            late: Vec::new(),
            players: Vec::new(),
            round: 0,
            seed: 1,
        }
    }

    fn random(&mut self, n: u32) -> u32 {
        self.seed = self.seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        (self.seed >> 16) % n
    }

    fn enter(&mut self, room: Room, toy: Toy) {
        let (sent, id) = (self.sent.clone(), room.me);
        let mut session = Session::new(room, false, Arc::new(move |o| crate::lock(&sent).push((id, o))));
        let mut toy = toy;
        session.receive(In::Rtt(160.0), &mut toy).unwrap();
        self.players.push(Player { id, session, toy });
    }

    fn tell(&mut self, msg: &Value) {
        for p in &mut self.players {
            p.session.receive(In::Text(msg.clone()), &mut p.toy).unwrap();
        }
    }

    /// What was sent goes on its way, what has arrived is received, each
    /// player runs a frame if it can.
    fn round(&mut self) {
        self.round += 1;
        let sent = std::mem::take(&mut *crate::lock(&self.sent));
        for (from, o) in sent {
            let lossy = matches!(o, Out::Datagram(_));
            let (to, msg) = match o {
                Out::Text(mut v) => {
                    v["from"] = from.into();
                    (v["to"].as_u64().map(|t| t as u8), Ok(v))
                }
                Out::Binary(mut b) | Out::Datagram(mut b) => {
                    b[1] = from;
                    (Some(b[0]).filter(|t| *t != EVERYONE), Err(b))
                }
            };
            for i in 0..self.players.len() {
                let id = self.players[i].id;
                if id == from || to.is_some_and(|t| t != id) || (lossy && self.random(2) == 0) {
                    continue;
                }
                // The WebSocket keeps the order; datagrams come sooner.
                let after = if lossy { 1 + self.random(2) } else { 5 };
                self.late.push((self.round + after, id, msg.clone()));
            }
        }
        let now = self.round;
        let (due, late) = std::mem::take(&mut self.late).into_iter().partition(|m| m.0 <= now);
        self.late = late;
        let due: Vec<_> = due;
        for (_, to, msg) in due {
            let Some(p) = self.players.iter_mut().find(|p| p.id == to) else {
                continue;
            };
            let msg = match msg {
                Ok(v) => In::Text(v),
                Err(b) => In::Binary(b, Instant::now()),
            };
            p.session.receive(msg, &mut p.toy).unwrap();
        }
        for i in 0..self.players.len() {
            if self.random(4) == 0 {
                let buttons = self.random(1 << 16) as u16;
                self.players[i].session.input.buttons = buttons;
            }
            let p = &mut self.players[i];
            p.session.tick();
            p.session.step(&mut p.toy);
        }
    }

    fn rounds(&mut self, n: u32) {
        for _ in 0..n {
            self.round();
            // States are packed in threads.
            if self.players.iter().any(|p| p.session.waiting()) {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    }

    /// Each frame compared by two members or more, and that they agreed.
    #[track_caller]
    fn agree(&self) {
        for p in &self.players {
            assert!(p.session.started(), "P{} plays", p.id);
            assert_eq!(p.session.note, None, "P{}", p.id);
            let checks = &p.session.checks;
            assert!(checks.values().any(|c| c.len() == self.players.len()), "checked");
            for (frame, sums) in checks {
                assert!(sums.values().all(|s| Some(s) == sums.values().next()), "frame {frame}");
            }
        }
    }
}

fn a_room_plays(rollback: bool) {
    let mut net = Net::new();
    let host = Toy {
        memory: 42,
        cards: [vec![7; 100], Vec::new()],
        ..Toy::default()
    };
    net.enter(room(0, 2, rollback), host);
    net.enter(room(1, 2, rollback), Toy::default());
    net.rounds(300);
    assert_eq!(net.players[1].toy.cards[0], [7; 100]);
    // The first to arrive got the second controller.
    assert_eq!(net.players[1].session.status().ports, held(&[&[0], &[1]]));
    // Another comes in the middle of the game.
    net.tell(&json!({"type": "joined", "id": 2, "name": "P2"}));
    net.enter(room(2, 3, rollback), Toy::default());
    net.rounds(500);
    net.agree();
    assert!(net.players.iter().all(|p| p.toy.ran > 300), "nobody waits for ever");

    // The controllers change hands.
    let ports = held(&[&[2], &[0, 1]]);
    let h = &mut net.players[0];
    h.session.receive(In::Ports(ports.clone()), &mut h.toy).unwrap();
    net.rounds(400);
    net.agree();
    assert_eq!(net.players[2].session.status().ports, ports);

    // The host leaves: the next goes on, the other takes its state.
    net.players.remove(0);
    net.tell(&json!({"type": "left", "id": 0}));
    net.tell(&json!({"type": "host", "id": 1, "epoch": 4}));
    net.rounds(500);
    net.agree();
    assert_eq!(net.players[0].session.status().ports, held(&[&[2], &[1]]));
}

#[test]
fn a_room_plays_in_step() {
    a_room_plays(false);
}

#[test]
fn a_room_plays_with_rollback() {
    a_room_plays(true);
}

/// A guest brings a cartridge: the host links it, and everyone has it.
fn a_member_brings_a_cartridge(rollback: bool) {
    let mut net = Net::new();
    net.enter(
        room(0, 3, rollback),
        Toy {
            memory: 42,
            ..Toy::default()
        },
    );
    net.enter(room(1, 3, rollback), Toy::default());
    net.enter(room(2, 3, rollback), Toy::default());
    net.rounds(300);
    net.players[1].session.bring(5, vec![9; 32]);
    net.rounds(20);
    assert!(net.players[2].session.brought(5).is_none(), "for the host alone");
    let host = &mut net.players[0];
    let save = host.session.brought(5).expect("it came");
    assert_eq!(save, [9; 32]);
    host.session.change(&mut host.toy, |t| t.eat(99));
    // Only the host changes it.
    let guest = &mut net.players[2];
    guest.session.change(&mut guest.toy, |t| t.eat(1));
    net.rounds(50);
    for p in &net.players[1..] {
        assert!(p.session.note.as_ref().is_some_and(|n| n.0.contains("state again")));
    }
    for p in &mut net.players {
        p.session.note = None;
    }
    net.rounds(400);
    net.agree();
}

#[test]
fn a_cartridge_is_brought_in_step() {
    a_member_brings_a_cartridge(false);
}

#[test]
fn a_cartridge_is_brought_with_rollback() {
    a_member_brings_a_cartridge(true);
}

/// A change while a member is still to load the state it was sent: it gets
/// the changed one too.
#[test]
fn a_change_reaches_who_is_joining() {
    for rollback in [false, true] {
        let mut net = Net::new();
        net.enter(room(0, 2, rollback), Toy::default());
        net.enter(room(1, 2, rollback), Toy::default());
        while net.players[0].session.sent_at.is_empty() {
            net.round();
        }
        let host = &mut net.players[0];
        assert!(!host.session.members[&1].playing);
        for v in [99, 98] {
            host.session.change(&mut host.toy, |t| t.eat(v));
        }
        // (Before the first comparison, which finds them alike.)
        net.rounds(60);
        for p in &mut net.players {
            p.session.note = None;
        }
        net.rounds(300);
        net.agree();
    }
}

/// Who brings a console plays on it; those after one that goes move up.
#[test]
fn controllers_follow_the_consoles() {
    let mut net = Net::new();
    for id in 0..4 {
        net.enter(room(id, 4, false), Toy::default());
    }
    net.rounds(300);
    let host = &mut net.players[0].session;
    host.linked(1, 1);
    host.linked(1, 2);
    assert_eq!(host.wanted, held(&[&[0], &[2]]));
    host.linked(2, 1);
    host.linked(3, 3);
    net.rounds(300);
    net.agree();
    assert_eq!(net.players[3].session.mine(), [false, false, false, true]);
    assert_eq!(net.players[1].session.status().ports, held(&[&[0], &[2], &[1], &[3]]));
    let host = &mut net.players[0].session;
    host.unlinked(1, 2);
    assert_eq!(host.wanted, held(&[&[0], &[1], &[3]]));
    host.unlinked(2, 1);
    assert_eq!(host.wanted, held(&[&[0], &[1]]));
    // (A room has two controllers.)
    host.unlinked(1, 0);
    assert_eq!(host.wanted, held(&[&[0], &[1]]));
}

/// A state that needs a cartridge still on its way: asked for again once it
/// is here.
#[test]
fn a_state_waits_for_its_cartridge() {
    let mut net = Net::new();
    net.enter(
        room(0, 2, true),
        Toy {
            memory: 42,
            ..Toy::default()
        },
    );
    let lacks = Toy {
        lacks: true,
        ..Toy::default()
    };
    net.enter(room(1, 2, true), lacks);
    net.rounds(100);
    let guest = &mut net.players[1];
    assert!(guest.session.waiting() && guest.session.lacking);
    guest.toy.lacks = false;
    // (The host sends a member its state every few seconds at most.)
    net.players[0].session.sent_at.clear();
    net.players[1].session.no_longer_lacks();
    net.rounds(400);
    net.agree();
}

fn drifting(rollback: bool) {
    let mut net = Net::new();
    net.enter(room(0, 2, rollback), Toy::default());
    net.enter(room(1, 2, rollback), Toy::default());
    net.rounds(200);
    net.players[1].toy.eat(5);
    net.players[1].toy.kept.values_mut().for_each(|m| *m ^= 1);
    net.rounds(300);
    let note = net.players[1].session.note.clone().expect("told").0;
    assert!(note.starts_with("Got the game's state again"), "{note}");
    net.players.iter_mut().for_each(|p| {
        p.session.note = None;
        p.session.checks.clear();
    });
    net.rounds(300);
    net.agree();
}

#[test]
fn a_member_who_drifts_gets_the_hosts_state() {
    drifting(false);
    drifting(true);
}

#[test]
fn who_left_the_game_is_not_waited_for() {
    let mut net = Net::new();
    net.enter(room(0, 2, false), Toy::default());
    net.enter(room(1, 2, false), Toy::default());
    net.rounds(200);
    net.players.pop();
    net.rounds(50);
    let ran = net.players[0].toy.ran;
    net.rounds(20);
    assert_eq!(net.players[0].toy.ran, ran, "waits");
    net.tell(&json!({"type": "idle", "from": 1, "epoch": 3}));
    net.rounds(20);
    assert_eq!(net.players[0].toy.ran, ran + 20);
    assert_eq!(net.players[0].session.status().ports, held(&[&[0]]));
    // The controller they left goes to who comes next: them, here.
    net.enter(room(1, 2, false), Toy::default());
    net.rounds(300);
    net.agree();
    assert_eq!(net.players[0].session.status().ports, held(&[&[0], &[1]]));
    // One the host takes back stays free.
    let h = &mut net.players[0];
    let alone = held(&[&[0]]);
    h.session.receive(In::Ports(alone.clone()), &mut h.toy).unwrap();
    net.players.pop();
    // (What they sent arrives before that they left.)
    net.rounds(10);
    net.tell(&json!({"type": "idle", "from": 1, "epoch": 3}));
    net.enter(room(1, 2, false), Toy::default());
    net.rounds(300);
    net.agree();
    assert_eq!(net.players[1].session.status().ports, alone);
    // A closed room leaves the host its game.
    net.tell(&json!({"type": "closed"}));
    let s = &net.players[0].session;
    assert!(!s.started() && !s.waiting());
}

/// As the web app writes them (`writePacket`, netplay.ts).
#[test]
fn inputs_are_written_as_the_web_app_does() {
    let p = Packet {
        pad: Pad {
            buttons: 0x4001,
            axes: [1, 2, 3, 4],
        },
        analog: true,
        ports: held(&[&[0, 2], &[1]]),
        sound: Some((1, vec![-2, 0x0102])),
        partial: false,
    };
    let mut w = Vec::new();
    write_packet(&mut w, 0x0001_0203, &p, true);
    let start = [0, 1, 2, 3, 0x40, 1, 1, 2, 3, 4, 1, 2, 0, 2, 1, 1];
    assert_eq!(w, [&start[..], &[1, 0, 2, 0xfe, 0xff, 2, 1]].concat());
    assert_eq!(Reader(&w).packet(), Some((0x0001_0203, p.clone())));
    // Four consoles linked.
    let four = Packet {
        ports: held(&[&[0, 2], &[1], &[], &[3]]),
        ..p.clone()
    };
    let mut w = Vec::new();
    write_packet(&mut w, 0x0001_0203, &four, true);
    assert_eq!(w, [&start[..], &[0xfe, 0, 1, 3], &[1, 0, 2, 0xfe, 0xff, 2, 1]].concat());
    assert_eq!(Reader(&w).packet(), Some((0x0001_0203, four)));
    let mut w = Vec::new();
    write_packet(&mut w, 0x0001_0203, &p, false);
    assert_eq!(w, [&start[..], &[LEFT_OUT]].concat());
    assert!(Reader(&w).packet().unwrap().1.partial);
    // Cut short: nothing, rather than a wrong one.
    assert!((0..w.len()).all(|n| Reader(&w[..n]).packet().is_none()));
}

#[test]
fn singers_have_their_sides() {
    let sing = |channels, samples: &[i16]| Packet {
        sound: Some((channels, samples.to_vec())),
        ..Packet::default()
    };
    let set = BTreeMap::from([(0, sing(2, &[1, 3, 5, 7])), (1, sing(1, &[10, 20]))]);
    // One each; the two channels of who holds one controller are mixed.
    assert_eq!(sung(&set, &held(&[&[0], &[1]])), Some(vec![2, 10, 6, 20]));
    // Both held by one: its own two sides.
    assert_eq!(sung(&set, &held(&[&[0], &[0]])), Some(vec![1, 3, 5, 7]));
    assert_eq!(sung(&set, &Ports::default()), None);
}
