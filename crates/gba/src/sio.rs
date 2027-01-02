//! The serial port: what it does with nothing plugged in, and its end of a
//! cable to other consoles (see `link`).

use serde::{Deserialize, Serialize};

const START: u16 = 0x80;
const INTERRUPT: u16 = 0x4000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// 8 or 32 bits each way between two consoles.
    Normal { long: bool },
    /// 16 bits from each of up to four consoles to all.
    Multiplayer,
    /// Bytes, as a computer's serial port.
    Uart,
    /// The four wires, by hand.
    General,
    /// A GameCube's controller port.
    JoyBus,
}

/// What a write asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Nothing,
    /// A transfer starts, which takes so many cycles.
    Start(u64),
    /// The one that ran is given up.
    Stop,
}

/// Where on a cable the console is: the first one leads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    pub id: u8,
    pub consoles: u8,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Sio {
    /// SIOMULTI0 to 3; the first two are SIODATA32 as well.
    data: [u16; 4],
    /// SIODATA8, SIOMLT_SEND.
    send: u16,
    cnt: u16,
    rcnt: u16,
    joycnt: u16,
    joy: [u16; 4],
    joystat: u16,
    /// Nothing plugged in: none.
    place: Option<Place>,
    /// The other consoles leave the shared wire up (`lets_go`).
    together: bool,
    /// The wire from the other console's output, between transfers.
    held: bool,
    /// What the transfer under way brings.
    incoming: [u16; 4],
    /// This console started one, which the others do not know of yet.
    pub started: bool,
    /// The wireless adapter is plugged in.
    #[serde(skip)]
    pub has_adapter: bool,
}

impl Sio {
    pub fn after_boot(&mut self) {
        self.rcnt = 0x8000;
    }

    pub fn mode(&self) -> Mode {
        match (self.rcnt >> 14, self.cnt >> 12 & 3) {
            (0 | 1, 0) => Mode::Normal { long: false },
            (0 | 1, 1) => Mode::Normal { long: true },
            (0 | 1, 2) => Mode::Multiplayer,
            (0 | 1, _) => Mode::Uart,
            (2, _) => Mode::General,
            _ => Mode::JoyBus,
        }
    }

    pub fn read(&self, reg: u32) -> Option<u16> {
        Some(match reg {
            0x120..0x128 => self.data[(reg as usize >> 1) & 3],
            0x128 => self.control(),
            0x12A => {
                if self.mode() == Mode::Uart {
                    0
                } else {
                    self.send
                }
            }
            0x134 => self.rcnt & 0xC1F0 | self.wires(),
            0x140 => self.joycnt,
            0x150 | 0x152 => self.joy[(reg as usize >> 1) & 3],
            // (What goes out is not read back.)
            0x154 | 0x156 => 0,
            0x158 => self.joystat,
            0x136 | 0x142 | 0x15A => 0,
            _ => return None,
        })
    }

    /// What the four wires show, by who pulls them: the shared clock and
    /// data, from the console before, to the one after.
    fn wires(&self) -> u16 {
        // (The cable ties the first console's third to the ground: games
        // know by it that there is a cable, and that they are first.)
        let before = self.place.is_none_or(|p| p.id > 0);
        let outside = 0b1001 | u16::from(self.together) << 1 | u16::from(before) << 2;
        match (self.mode(), self.place) {
            (Mode::Normal { .. }, _) => 0b0001 | u16::from(self.hears_up()) << 2,
            (Mode::General, None) => self.rcnt & 15,
            (Mode::General, Some(_)) => {
                let out = self.rcnt >> 4 & 15;
                self.rcnt & out | outside & !out
            }
            (Mode::JoyBus, None) => 0b1100,
            (Mode::JoyBus, Some(_)) => outside & 0b1100,
            (Mode::Multiplayer | Mode::Uart, None) => 0b1111,
            (Mode::Multiplayer | Mode::Uart, Some(_)) => outside,
        }
    }

    fn control(&self) -> u16 {
        let v = self.cnt;
        match self.mode() {
            Mode::Multiplayer => {
                let base = v & 0x7F83;
                match self.place {
                    // (The wire is pulled up: a console alone is not first.)
                    None => base | 0xC,
                    Some(p) => base | u16::from(p.id > 0) << 2 | u16::from(self.together) << 3 | v & 0x40 | v & 0x30,
                }
            }
            Mode::Uart => v & 0x7F8F | 0x20,
            // (Nothing holds the other side's wire down.)
            _ => v & 0x7F8B | u16::from(self.hears_up()) << 2,
        }
    }

    /// The wire from the other side is up, between transfers of 8 or 32 bits.
    fn hears_up(&self) -> bool {
        if self.has_adapter {
            // (Ready or not: it answers this console's wire with the
            // opposite, or with the same while the clock is its own.)
            (self.cnt & 8 != 0) == (self.cnt & 1 == 0)
        } else {
            self.held || self.place.is_none()
        }
    }

    /// The wire that resets the wireless adapter is held up, by hand.
    pub fn resets(&self) -> bool {
        self.mode() == Mode::General && self.rcnt & 0x22 == 0x22
    }

    pub fn write(&mut self, reg: u32, v: u16, mask: u16) -> Change {
        let put = |old: u16, bits: u16| old & !(mask & bits) | v & mask & bits;
        match reg {
            0x120 | 0x122 if self.mode() == (Mode::Normal { long: true }) => {
                let i = (reg as usize >> 1) & 3;
                self.data[i] = put(self.data[i], 0xFFFF);
            }
            0x128 => {
                let old = self.cnt;
                // (Who it is, and errors, are of the last transfer.)
                self.cnt = put(old, 0x7F8F);
                return self.start(old);
            }
            0x12A => self.send = put(self.send, 0xFFFF),
            0x134 => self.rcnt = put(self.rcnt, 0xC1FF),
            0x140 => {
                // The three flags are taken back by writing them.
                self.joycnt = self.joycnt & !(v & mask & 7) & !(mask & 0x40) | v & mask & 0x40;
            }
            0x150..0x158 => {
                let i = (reg as usize >> 1) & 3;
                // (Only what goes out is written.)
                if i >= 2 {
                    self.joy[i] = put(self.joy[i], 0xFFFF);
                }
            }
            0x158 => self.joystat = put(self.joystat, 0x30),
            _ => {}
        }
        Change::Nothing
    }

    /// The control register was written over `old`.
    fn start(&mut self, old: u16) -> Change {
        if self.cnt & START == 0 {
            return if old & START != 0 {
                Change::Stop
            } else {
                Change::Nothing
            };
        }
        // (It waited for the other's clock, and goes by its own now.)
        let turned = matches!(self.mode(), Mode::Normal { .. }) && self.cnt & !old & 1 != 0;
        if old & START != 0 && !turned {
            return Change::Nothing;
        }
        match self.mode() {
            // (By the other's clock: when the other sends.)
            Mode::Normal { .. } if self.cnt & 1 == 0 => Change::Nothing,
            Mode::Normal { long } => {
                self.incoming = [if self.held || self.place.is_none() { 0xFFFF } else { 0 }; 4];
                self.started = true;
                let bits = if long { 32 } else { 8 };
                // (It takes a moment to start.)
                Change::Start(6 + bits * if self.cnt & 2 != 0 { 8 } else { 64 })
            }
            Mode::Multiplayer => match self.place {
                Some(p) if p.id == 0 => {
                    self.incoming = [0xFFFF; 4];
                    self.incoming[0] = self.send;
                    self.data = [0xFFFF; 4];
                    self.started = true;
                    Change::Start(self.multiplayer_cycles(p.consoles))
                }
                // Only the first console may.
                Some(_) => {
                    self.cnt &= !START;
                    Change::Nothing
                }
                None => Change::Nothing,
            },
            _ => Change::Nothing,
        }
    }

    /// Each sends a start, 16 bits and a stop, one after the other.
    fn multiplayer_cycles(&self, consoles: u8) -> u64 {
        let rate = [9_600, 38_400, 57_600, 115_200][usize::from(self.cnt & 3)];
        u64::from(crate::CLOCK) * 18 * u64::from(consoles) / rate
    }

    /// The transfer ends. True: with an interrupt.
    pub fn finish(&mut self) -> bool {
        self.cnt &= !START;
        match self.mode() {
            Mode::Normal { long: true } => self.data[..2].copy_from_slice(&self.incoming[..2]),
            Mode::Normal { long: false } => self.send = self.send & 0xFF00 | self.incoming[0] & 0xFF,
            Mode::Multiplayer => {
                self.data = self.incoming;
                let id = self.place.map_or(0, |p| u16::from(p.id));
                self.cnt = self.cnt & !0x70 | id << 4;
            }
            _ => return false,
        }
        self.cnt & INTERRUPT != 0
    }

    // What `link` needs.

    pub fn plug(&mut self, place: Place) {
        if self.place != Some(place) {
            self.place = Some(place);
            self.started = false;
        }
    }

    /// Out of the cable.
    pub fn unplug(&mut self) {
        if self.place.take().is_some() {
            (self.together, self.held, self.started) = (false, false, false);
        }
    }

    pub fn is_plugged(&self) -> bool {
        self.place.is_some()
    }

    /// Whether the wire all share for their data is up, as far as this
    /// console goes: it is unless someone holds it down, and games take it
    /// for all being ready.
    fn lets_go(&self) -> bool {
        match self.mode() {
            Mode::Multiplayer => true,
            // (An input, or put up.)
            Mode::General => self.rcnt & 0x20 == 0 || self.rcnt & 2 != 0,
            _ => false,
        }
    }

    /// What the others' ports show this one, the `me`th, between transfers.
    pub fn see(&mut self, all: &[Self], me: usize) {
        self.together = all.iter().enumerate().all(|(j, other)| j == me || other.lets_go());
        self.held = before(all.len(), me).is_some_and(|j| all[j].cnt & 8 != 0);
    }

    /// Whether this one takes part in a transfer that `other` starts.
    pub fn joins(&self, other: &Self) -> bool {
        match self.mode() {
            Mode::Multiplayer => other.mode() == Mode::Multiplayer,
            // (It waits for the other's clock.)
            mode @ Mode::Normal { .. } => mode == other.mode() && self.cnt & (START | 1) == START,
            _ => false,
        }
    }

    /// It waits for another's clock, for 32 bits.
    pub fn awaits(&self) -> bool {
        self.mode() == (Mode::Normal { long: true }) && self.cnt & (START | 1) == START
    }

    /// What it sends then.
    pub fn word(&self) -> u32 {
        u32::from(self.data[0]) | u32::from(self.data[1]) << 16
    }

    /// The same, if it sends so many bits.
    pub fn sends_word(&self) -> Option<u32> {
        (self.mode() == (Mode::Normal { long: true })).then(|| self.word())
    }

    pub fn bring_word(&mut self, word: u32) {
        self.bring([word as u16, (word >> 16) as u16, 0, 0]);
    }

    /// What all get in a multiplayer transfer: what each who takes part
    /// sends.
    pub fn sent(all: &[Self], from: usize, joins: &[usize]) -> [u16; 4] {
        let mut sent = all[from].incoming;
        for &j in joins {
            sent[j & 3] = all[j].send;
        }
        sent
    }

    /// What the `me`th gets in a normal transfer: each sends to the next.
    pub fn passed(all: &[Self], me: usize) -> [u16; 4] {
        let Some(from) = before(all.len(), me).map(|j| &all[j]) else {
            return [0; 4];
        };
        match from.mode() {
            Mode::Normal { long: true } => from.data,
            Mode::Normal { .. } => [from.send; 4],
            _ => [if from.cnt & 8 != 0 { 0xFFFF } else { 0 }; 4],
        }
    }

    /// The transfer this one started will bring this.
    pub fn bring(&mut self, all: [u16; 4]) {
        self.incoming = all;
    }

    /// Another's transfer starts, which will bring this.
    pub fn join(&mut self, all: [u16; 4]) {
        self.incoming = all;
        if self.mode() == Mode::Multiplayer {
            self.data = [0xFFFF; 4];
        }
        self.cnt |= START;
    }

    pub fn is_whole(&self) -> bool {
        self.place.is_none_or(|p| p.id < 4 && p.consoles <= 4)
    }
}

/// Whose output the `me`th's input is wired to: the one before's. Two
/// consoles hear each other; of more, the first hears nobody.
fn before(count: usize, me: usize) -> Option<usize> {
    if count == 2 { Some(1 - me) } else { me.checked_sub(1) }
}
