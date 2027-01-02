// Netplay's game, in the emulator worker: the members of a room run the
// same game in step (lockstep). Each sends its controller input for frame
// f + its delay before running frame f. A frame runs once the host's input
// for it is known (it carries who owns each controller) and the input of
// every owner: members who own no controller only watch, and nobody waits
// for them. The page holds the room's connection (room-link.ts) and relays
// the game's messages; the server routes them (see the server's
// netplay.rs).
//
// Every CHECK_EVERY frames, members compare a checksum of the machine with
// the one of the member with the controls (the host when it has some):
// a member whose checksum differs asks it for its state, and loads it.
// Members joining get the host's state the same way.
//
// Rollback rooms (an administrators' setting, see the server's
// settings.rs) hide the delay rather than wait: each member runs the next
// frame at once, with the inputs not there yet predicted (each player's
// last one repeated), and keeps the machine's state before every frame
// (the core's rewind states). When an input arrives that is not the one
// predicted, it goes back to that frame and runs the frames since again
// (their sound is dropped: the predicted frames' was played). It waits
// only when the oldest frame missing an input is MAX_ROLLBACK frames back,
// and lets a frame go by now and then when it runs ahead of the others,
// for corrections to stay short on both sides. Checksums and states sent
// to others are of frames every input of which is known.
//
// Inputs also go as datagrams where the room has a datagram session
// (room-link.ts): each carries the sender's last BUNDLE inputs, so that
// one lost is covered by the next. The WebSocket copy still comes: the
// first to arrive counts.
//
// SingStar's microphones go with the inputs: each member's own (up to two,
// one a player) at 16 kHz, a video frame's worth in each input, over the
// WebSocket only (datagrams carry the inputs without them, and are not
// counted for those that had some). Each frame's microphone samples are
// those of the members owning the controllers: the first controller's
// owners sing on the left (the first player's microphone), the second's on
// the right; a member owning both sings its own two on both sides. So every
// member gives the console the same samples at the same frame.
//
// The PS2's rooms run in lockstep (its states are too large to keep every
// frame), whatever the room's mode.
//
// Each change of game or host starts an epoch, and messages of earlier
// ones are dropped. A session lasts one game: the page starts another
// player for the next. When the host leaves, the member who takes over
// goes on, and the others get its state.

import type { RoomMachine as Emulator } from "./machine";
import { PORTS, hostAlone, type Axes, type Half, type Member, type NetStatus, type Ports, type RoomSnapshot, type SplitView, sharedNow } from "./protocol";

const OPPOSITE: Record<Half, Half> = { top: "bottom", bottom: "top", left: "right", right: "left" };

const EVERYONE = 255;

// Binary message kinds, after the [to, from] header; then the epoch's low
// byte.
const INPUT = 1;
const SNAPSHOT = 2;
const CHECK = 3;
/** The last inputs of a member, and its frame (datagrams). */
const INPUTS = 4;
/** What a member's cartridge has saved, for the host to link its console. */
const CARTRIDGE = 5;
const BUNDLE = 8;
/** The microphones' rate in packets. */
export const SOUND_RATE = 16_000;
/** A packet's sound channels when its datagram copy left them out. */
const SOUND_LEFT_OUT = 0xff;
/** Before them, when someone holds the third or fourth controller: who
 * does. */
const MORE_PORTS = 0xfe;

const CHECK_EVERY = 120;
/** Frames of input kept, to replay after loading another member's state. */
const HISTORY = 600;
const MAX_DELAY = 15;
/** Frames behind the host past which a member asks for its state. */
const TOO_FAR_BEHIND = 600;
/** Rollback: the most frames run on predicted inputs, the states kept (a
 * slot each, by frame), and the input delay at most (fewer corrections,
 * at the cost of the delay it hides). */
const MAX_ROLLBACK = 8;
const RING = MAX_ROLLBACK + 2;
const ROLLBACK_DELAY = 4;
/** Rollback: the frames run again last that are drawn scaled, the ones
 * before them drawn at native resolution only (nobody sees them): the
 * picture shown next was drawn in the frame before (double buffering), or
 * up to four before at 30 pictures a second. */
const DRAWN_AGAIN = 4;
/** Rollback: frames ahead of the others past which a frame is let go by,
 * and frames between two. */
const LEAD = 1.5;
const IDLE_EVERY = 4;
/** A guest asks for the host's state again this often until it gets it
 * (the host may still be starting the game), and the host sends it at most
 * this often to one member. */
const HELLO_EVERY = 4000;
/** A state waits this long for the cartridges of the consoles in it, in ms. */
const LACKS_MOST = 10_000;

interface Packet {
  buttons: number;
  axes: Axes;
  /** The Analog button was pressed. */
  analog: boolean;
  /** Controller owners: host packets only. */
  ports: Ports;
  /** The member's microphones for the frame (SOUND_RATE, interleaved by
   * channel): one channel, or two (the first player's, the second's). */
  sound?: { channels: 1 | 2; samples: Int16Array } | null;
  /** A datagram's copy, its sound left out: the WebSocket's counts. */
  partial?: boolean;
}

/** A little binary writer. */
class Writer {
  private buf = new Uint8Array(64);
  private view = new DataView(this.buf.buffer);
  length = 0;
  private room(n: number) {
    if (this.length + n <= this.buf.length) return;
    const bigger = new Uint8Array(Math.max(this.buf.length * 2, this.length + n));
    bigger.set(this.buf);
    this.buf = bigger;
    this.view = new DataView(bigger.buffer);
  }
  u8(v: number) {
    this.room(1);
    this.view.setUint8(this.length++, v);
    return this;
  }
  u16(v: number) {
    this.room(2);
    this.view.setUint16(this.length, v);
    this.length += 2;
    return this;
  }
  u32(v: number) {
    this.room(4);
    this.view.setUint32(this.length, v);
    this.length += 4;
    return this;
  }
  bytes(b: Uint8Array) {
    this.room(b.length);
    this.buf.set(b, this.length);
    this.length += b.length;
    return this;
  }
  done(): Uint8Array {
    return this.buf.slice(0, this.length);
  }
}

class Reader {
  private at = 0;
  constructor(private readonly view: DataView) {}
  u8() {
    return this.view.getUint8(this.at++);
  }
  u16() {
    const v = this.view.getUint16(this.at);
    this.at += 2;
    return v;
  }
  u32() {
    const v = this.view.getUint32(this.at);
    this.at += 4;
    return v;
  }
  bytes(n: number) {
    const b = new Uint8Array(this.view.buffer, this.view.byteOffset + this.at, n);
    this.at += n;
    return b;
  }
  get left() {
    return this.view.byteLength - this.at;
  }
}

const NEUTRAL: Omit<Packet, "ports"> = { buttons: 0, axes: [128, 128, 128, 128], analog: false };

const samePacket = (a: Packet, b: Packet) =>
  a.buttons === b.buttons &&
  a.analog === b.analog &&
  a.axes.every((v, i) => v === b.axes[i]) &&
  JSON.stringify(a.ports) === JSON.stringify(b.ports);

/** Rollback: the inputs a frame ran with, and whose were predicted. */
interface Used {
  set: Map<number, Packet>;
  predicted: Set<number>;
}

/** A packet; `sound` false: without its sound (datagrams), marked so. */
function writePacket(w: Writer, frame: number, p: Packet, sound = true) {
  w.u32(frame).u16(p.buttons);
  p.axes.forEach((a) => w.u8(a));
  w.u8(p.analog ? 1 : 0);
  const owned = (ids: number[]) => {
    w.u8(ids.length);
    ids.forEach((id) => w.u8(id));
  };
  p.ports.slice(0, 2).forEach(owned);
  const more = p.ports.slice(2);
  if (more.some((ids) => ids.length)) {
    w.u8(MORE_PORTS);
    more.forEach(owned);
  }
  if (!p.sound) w.u8(0);
  else if (!sound) w.u8(SOUND_LEFT_OUT);
  else {
    const s = p.sound.samples;
    w.u8(p.sound.channels).u16(s.length);
    w.bytes(new Uint8Array(s.buffer, s.byteOffset, s.byteLength));
  }
}

function readPacket(r: Reader): [number, Packet] {
  const frame = r.u32();
  const buttons = r.u16();
  const axes: Axes = [r.u8(), r.u8(), r.u8(), r.u8()];
  const analog = r.u8() === 1;
  const owners = () => Array.from({ length: r.u8() }, () => r.u8());
  const ports: Ports = [owners(), owners(), [], []];
  let channels = r.u8();
  if (channels === MORE_PORTS) {
    ports[2] = owners();
    ports[3] = owners();
    channels = r.u8();
  }
  const p: Packet = { buttons, axes, analog, ports };
  if (channels === SOUND_LEFT_OUT) p.partial = true;
  else if (channels === 1 || channels === 2) {
    const n = r.u16();
    // Copied: aligned for the view, and kept after the message.
    p.sound = { channels, samples: new Int16Array(r.bytes(n * 2).slice().buffer) };
  }
  return [frame, p];
}

const median = (xs: number[]) => (xs.length ? [...xs].sort((a, b) => a - b)[xs.length >> 1]! : null);
const owners = (ports: Ports) => [...new Set(ports.flat())];

export interface SessionHooks {
  emu: () => Emulator | null;
  /** Runs a frame for real: audio, pads, stats. */
  runFrame: () => void;
  /** Time spent running frames again (rollback), in ms: the next frame's
   * cost, for the stats. */
  spent?: (ms: number) => void;
  status: (s: NetStatus) => void;
  /** Sends a message to the room (through the page). */
  send: (data: string | Uint8Array) => void;
  /** Sends a datagram to the room, if it has a datagram session. */
  sendDatagram?: (data: Uint8Array) => void;
  gzip: (data: Uint8Array, decompress?: boolean) => Promise<Uint8Array>;
  /** This member got the game's state and runs it. */
  onStarted?: () => void;
  /** This member's microphones (SingStar), `frames` frames of them at
   * SOUND_RATE, interleaved left and right; null without any. */
  takeSound?: (frames: number) => Int16Array | null;
  /** Resolves once the linked consoles' cartridges, if there are any, are at
   * hand: for a state that has both. */
  ready?: () => Promise<void>;
  /** Host: what a member's console, by its id, has saved in its cartridge. */
  onCartridge?: (id: number, save: Uint8Array) => void;
}

interface MemberState {
  name: string;
  registered: boolean;
  /** Runs this game in step. */
  playing: boolean;
  rtt: number | null;
}

export class Session {
  private state: NetStatus["state"] = "syncing";
  private readonly me: number;
  /** Who hosts the room, and the epoch (see above). */
  private host: number;
  private epoch: number;
  /** Host: members who asked for the state before it ran the game, and
   * when each was last sent it. */
  private readonly askers = new Set<number>();
  private readonly sentAt = new Map<number, number>();
  /** Members a state is being made for (a PS2's takes a while). */
  private readonly sending = new Set<number>();
  private readonly sendAgain = new Set<number>();
  /** The host's states, loaded as they came; how many did. */
  private states = 0;
  private loads: Promise<void> = Promise.resolve();
  private started = false;
  private frame = 0;
  private nextSend = 0;
  private delay = 1;
  /** Inputs by frame, then member. */
  private readonly inputs = new Map<number, Map<number, Packet>>();
  private readonly history = new Map<number, Map<number, Packet>>();
  /** The last frame the host's input is known for. */
  private latestHost = -1;
  private readonly members = new Map<number, MemberState>();
  /** Owners of the frame just run. */
  private ports: Ports;
  /** Host only: the owners to send with the next input. */
  private wantedPorts: Ports;
  private autoAssigned: boolean;
  /** Checksums by frame, then member. */
  private readonly checks = new Map<number, Map<number, number>>();
  private checkFloor = 0;
  private resyncAskedAt = 0;
  private pendingAnalog = false;
  private rtts: number[] = [];
  private readonly timers: ReturnType<typeof setInterval>[] = [];
  private stalledSince = 0;
  private waitingFor: string[] = [];
  private note: string | undefined;
  /** Split screen, set by the host: display only, not part of the game. */
  private view: SplitView;
  /** Rollback (see above): the room's mode, for its life. */
  private readonly rollback: boolean;
  /** The inputs each frame ran with, by frame. */
  private readonly used = new Map<number, Used>();
  /** The first frame some input of which is not known yet (or this.frame):
   * the states before it and before every frame up to it are final. */
  private frontier = 0;
  /** The earliest frame run on an input that turned out otherwise. */
  private rollbackFrom: number | null = null;
  /** Each member's last input known, and its frame: the prediction. */
  private readonly lastReal = new Map<number, [number, Packet]>();
  /** Each member's frame when it last sent an input, and when it came. */
  private readonly remoteFrames = new Map<number, { frame: number; at: number }>();
  private idledAt = 0;
  /** Checksums sent up to this frame. */
  private checkedUpTo = -1;
  /** Frames run again: since the last report, and over the one before. */
  private replayed = 0;
  private replayedRecent = 0;
  /** This member's last inputs sent, for the datagrams. */
  private readonly sent: [number, Packet][] = [];
  /** This member's controller: the keyboard and first gamepad. */
  input: { buttons: number; axes: Axes } = { buttons: 0, axes: [128, 128, 128, 128] };

  /** Joins the room's game: the host runs it from its machine as it is;
   * the others ask the host for its state. */
  constructor(
    room: RoomSnapshot,
    private readonly hooks: SessionHooks,
    /** Lockstep whatever the room's mode: for consoles whose states are too
     * heavy to keep each frame. */
    lockstep = false,
  ) {
    this.me = room.me;
    this.host = room.host;
    this.epoch = room.epoch;
    for (const m of room.members) {
      this.members.set(m.id, { name: m.name, registered: m.registered, playing: m.id === this.host, rtt: m.rtt });
    }
    this.ports = room.ports;
    this.wantedPorts = room.ports;
    this.autoAssigned = room.assigned;
    this.view = room.view;
    this.rollback = room.rollback && !lockstep;
    this.timers.push(setInterval(() => this.adapt(), 2000));
    this.timers.push(
      setInterval(() => {
        if (!this.started && this.state === "syncing" && !this.isHost) this.hello();
      }, HELLO_EVERY),
    );
    if (this.isHost) this.begin(0);
    else this.hello();
  }

  /** Left, or the room ended: a host plays on alone. */
  get ended(): boolean {
    return this.state === "ended";
  }

  /** This member hosts the room. */
  get isHost(): boolean {
    return this.me === this.host;
  }

  /** Running in step with the room. */
  get lockstep(): boolean {
    return this.started;
  }

  /** Nothing to run: a guest waiting for the host's state, or left
   * behind. The host plays on once the room is gone. */
  get waiting(): boolean {
    if (this.started) return false;
    return this.state === "syncing" || !this.isHost;
  }

  /** The half of the screen to hide from this member: the other
   * player's, when it holds one controller and the host splits the view. */
  get hiddenHalf(): Half | null {
    if (!this.view || !this.started) return null;
    const mine = [0, 1].filter((port) => this.ports[port]!.includes(this.me));
    if (mine.length !== 1) return null;
    const myHalf = mine[0] === 0 ? this.view : OPPOSITE[this.view];
    return OPPOSITE[myHalf];
  }

  /** The split screen (the page sends it to the others). */
  setView(view: SplitView) {
    this.view = view;
    this.report();
  }

  /** The last `step` let a frame go by, to fall back in step with the
   * players (rollback): it must take a frame's time, or the pacing (the
   * audio queue, the timer) runs the next one at once and nothing changes. */
  idled = false;

  /** Frames to run quickly to catch up with the host (after a pause). */
  get behind(): number {
    if (!this.started) return 0;
    const slack = this.rollback ? this.delay + MAX_ROLLBACK : MAX_DELAY + 2;
    return Math.max(0, this.latestHost - slack - this.frame);
  }

  setPorts(ports: Ports) {
    if (!this.isHost) return;
    this.wantedPorts = ports;
    this.autoAssigned = true;
    this.report();
  }

  pressAnalog() {
    this.pendingAnalog = true;
  }

  /** Out of the room: the game goes on alone, for a host. */
  close(note?: string) {
    this.started = false;
    this.timers.forEach(clearInterval);
    this.setState("ended", note ?? "");
  }

  /** Sends the host what the cartridge of this member's console has saved. */
  async sendCartridge(id: number, save: Uint8Array) {
    if (this.isHost) return this.hooks.onCartridge?.(id, save);
    const epoch = this.epoch;
    const gz = await this.hooks.gzip(save);
    if (epoch === this.epoch) this.sendBinary(this.host, new Writer().u8(CARTRIDGE).u8(epoch & 0xff).u32(id).bytes(gz).done());
  }

  /** Changes with the game and with the host. */
  get now(): number {
    return this.epoch;
  }

  /** Two controllers, or as many as the game takes. */
  private get pads(): number {
    return this.hooks.emu()?.senses?.includes("pads") ? PORTS : 2;
  }

  /** Whether the game's controllers are held, those of consoles linked
   * left out. */
  private allHeld(): boolean {
    return this.wantedPorts.slice(0, this.pads).every((ids) => ids.length > 0);
  }

  /** Host: the `k`th console is a member's, linked now: that member plays on
   * it, and nowhere else. (The host keeps what it has.) */
  linked(k: number, by: number) {
    if (by === this.host) return;
    this.letGo(by);
    this.wantedPorts = this.wantedPorts.map((ids, p) => (p === k ? [by] : ids)) as Ports;
    this.autoAssigned = this.allHeld();
    this.report();
  }

  /** Host: the `k`th console went, and those after it moved up, with their
   * players. (The last one's keeps its controller: a room has two.) */
  unlinked(k: number, left: number) {
    const ports = [...this.wantedPorts];
    if (left > 0) ports.push(...ports.splice(k, 1).map(() => []));
    this.wantedPorts = ports.map((ids, p) => (p > Math.max(1, left) ? [] : ids)) as Ports;
    this.report();
  }

  /** Host: changes the machine otherwise than by the controllers (a
   * console linked), and gives everyone the result. At the last frame all
   * inputs of which are known, in a rollback room: nobody goes back before
   * it. */
  change(what: (emu: Emulator) => void) {
    const emu = this.hooks.emu();
    if (!emu || !this.started || !this.isHost) return;
    if (this.rollback && this.frontier < this.frame && this.frame - this.frontier < RING) {
      const from = this.frontier;
      emu.rewindLoad(from % RING);
      try {
        what(emu);
      } finally {
        emu.rewindSave(from % RING);
        this.rerun(emu, from, false);
      }
    } else what(emu);
    // (Also those sent a state that do not run it yet: it is older.)
    for (const [id, m] of this.members) if (id !== this.me && (m.playing || this.sentAt.has(id))) void this.sendSnapshot(id, true);
  }

  private sendText(msg: object) {
    this.hooks.send(JSON.stringify(msg));
  }

  /** Sends a binary message: [to, from] then the body. */
  private sendBinary(to: number, body: Uint8Array) {
    const out = new Uint8Array(body.length + 2);
    out[0] = to;
    out.set(body, 2);
    this.hooks.send(out);
  }

  private name(id: number): string {
    return this.members.get(id)?.name ?? `Player ${id}`;
  }

  private noteTimer: ReturnType<typeof setTimeout> | undefined;

  /** A note that goes away after a while. */
  private flash(text: string) {
    this.note = text;
    this.report();
    clearTimeout(this.noteTimer);
    this.noteTimer = setTimeout(() => {
      if (this.note !== text) return;
      this.note = undefined;
      this.report();
    }, 10_000);
  }

  private setState(state: NetStatus["state"], note?: string) {
    this.state = state;
    if (note !== undefined) this.note = note || undefined;
    this.report();
  }

  private report() {
    const members: Member[] = [...this.members].map(([id, m]) => ({
      id,
      name: m.name,
      host: id === this.host,
      registered: m.registered,
      me: id === this.me,
      playing: m.playing,
      rtt: id === this.me ? median(this.rtts) : m.rtt,
    }));
    this.hooks.status({
      state: this.state,
      epoch: this.epoch,
      me: this.me,
      members,
      ports: this.isHost ? this.wantedPorts : this.ports,
      assigned: this.autoAssigned,
      delay: this.started ? this.delay : null,
      rollback: this.rollback && this.started ? { ahead: this.frame - this.frontier, replayed: this.replayedRecent } : null,
      waitingFor: this.waitingFor,
      view: this.view,
      hidden: this.hiddenHalf,
      note: this.note,
    });
  }

  /** Sets this member's delay from the round trips to the server: input
   * goes through it, from this member to the slowest other. */
  private adapt() {
    const mine = median(this.rtts);
    if (mine === null) return;
    const others = [...this.members].filter(([id]) => id !== this.me).map(([, m]) => m.rtt ?? mine);
    const emu = this.hooks.emu();
    const frameMs = 1000 / (emu?.isPal ? 50 : 60);
    const delay = others.length ? Math.ceil((mine / 2 + Math.max(...others) / 2) / frameMs) + 1 : 1;
    this.delay = Math.min(this.rollback ? ROLLBACK_DELAY : MAX_DELAY, Math.max(1, delay));
    this.replayedRecent = this.replayed;
    this.replayed = 0;
    this.report();
  }

  /** Starts an epoch: what was under way is dropped. */
  private newEpoch(epoch: number) {
    this.epoch = epoch;
    this.started = false;
    this.inputs.clear();
    this.history.clear();
    this.used.clear();
    this.sent.length = 0;
    this.lastReal.clear();
    this.remoteFrames.clear();
    this.rollbackFrom = null;
    this.checkedUpTo = -1;
    this.checks.clear();
    this.checkFloor = 0;
    this.latestHost = -1;
    this.stalledSince = 0;
    this.waitingFor = [];
    this.resyncAskedAt = 0;
    this.askers.clear();
    this.sentAt.clear();
    for (const [id, m] of this.members) m.playing = id === this.host;
  }

  /** Host: runs in step with the room from `frame` (inputs go through
   * it), and sends its state to those who asked. */
  private begin(frame: number) {
    this.started = true;
    this.frame = frame;
    this.nextSend = frame;
    this.checkFloor = frame;
    this.frontier = frame;
    this.rollbackFrom = null;
    this.checkedUpTo = frame - 1;
    const me = this.members.get(this.me);
    if (me) me.playing = true;
    this.setState("playing", "");
    for (const id of this.askers) void this.sendSnapshot(id);
    this.askers.clear();
    this.hooks.onStarted?.();
  }

  /** A guest asks the host for its state, to run in step with it. */
  private hello() {
    this.sendText({ type: "hello", to: this.host, epoch: this.epoch });
    this.setState("syncing");
  }

  /** A message from the room, relayed by the page. */
  receive(data: string | ArrayBuffer) {
    if (this.state === "ended") return;
    if (typeof data === "string") this.onText(JSON.parse(data) as Record<string, unknown>);
    else void this.onBinary(new DataView(data));
  }

  private onText(msg: Record<string, unknown>) {
    const from = typeof msg.from === "number" ? msg.from : null;
    // Requests of an earlier epoch are about what is gone.
    const request = msg.type === "hello" || msg.type === "resync" || msg.type === "playing" || msg.type === "idle";
    if (request && msg.epoch !== this.epoch) return;
    switch (msg.type) {
      case "game":
        // Another game (or none): the page starts another player.
        this.close();
        break;
      case "host": {
        // The host left: another member took over, and goes on.
        const id = Number(msg.id);
        const wasRunning = this.started;
        this.host = id;
        this.newEpoch(Number(msg.epoch));
        if (!this.isHost) this.hello();
        else if (wasRunning) {
          // The controllers stay with who has them (who left let go of theirs).
          this.wantedPorts = this.ports.map((ids) => ids.filter((x) => this.members.has(x))) as Ports;
          this.autoAssigned = this.allHeld();
          if (this.wantedPorts.every((ids) => !ids.length)) this.wantedPorts = hostAlone(this.me);
          this.begin(this.frame);
        } else {
          // Not in step yet: nothing to go on from. The page stops the game.
          this.close();
        }
        this.report();
        break;
      }
      case "joined": {
        const id = Number(msg.id);
        this.members.set(id, { name: String(msg.name), registered: msg.registered === true, playing: false, rtt: null });
        this.report();
        break;
      }
      case "left": {
        const id = Number(msg.id);
        this.members.delete(id);
        this.askers.delete(id);
        this.letGo(id);
        this.report();
        break;
      }
      case "idle":
        // A member left the game (not the room): nobody waits for it.
        if (from !== null) {
          const m = this.members.get(from);
          if (m) m.playing = false;
          this.letGo(from);
          this.report();
        }
        break;
      case "closed":
        this.close("The room was closed.");
        break;
      case "hello":
        // A member wants the game's state, to start (or to catch up); once
        // the game runs, when it is starting.
        if (this.isHost && from !== null) {
          if (!this.started) this.askers.add(from);
          else if (performance.now() - (this.sentAt.get(from) ?? -Infinity) > HELLO_EVERY) void this.sendSnapshot(from);
        }
        break;
      case "resync":
        if (from !== null && this.started) {
          void this.sendSnapshot(from);
          this.flash(
            msg.reason === "behind"
              ? `${this.name(from)} was far behind: sent them the game's state.`
              : `${this.name(from)} drifted apart: sent them the game's state.`,
          );
        }
        break;
      case "playing":
        if (from !== null) {
          const m = this.members.get(from);
          if (m) m.playing = true;
          // The first guest to arrive gets the second controller, or the
          // one whose holder left.
          const free = ([1, 0, 2, 3] as const).slice(0, this.pads).find((p) => !this.wantedPorts[p].length);
          const held = this.wantedPorts.some((ids) => ids.includes(from));
          if (this.isHost && !this.autoAssigned && !held && free !== undefined) {
            this.wantedPorts = this.wantedPorts.map((ids, p) => (p === free ? [from] : ids)) as Ports;
            this.autoAssigned = this.allHeld();
          }
          this.report();
        }
        break;
      case "view":
        if (from === this.host) {
          const v = msg.view;
          this.view = v === "top" || v === "bottom" || v === "left" || v === "right" ? v : null;
          this.report();
        }
        break;
      case "rtt":
        if (from !== null) {
          const m = this.members.get(from);
          if (m) m.rtt = Number(msg.ms);
        }
        break;
      case "pong":
        if (typeof msg.t === "number") {
          this.rtts.push(sharedNow() - msg.t);
          if (this.rtts.length > 10) this.rtts.shift();
          if (this.rtts.length === 1) this.adapt();
        }
        break;
    }
  }

  /** Sends the machine's state, between two frames, with the inputs known
   * for the frames ahead. `changed`: one being sent is not enough, another
   * follows it. */
  private async sendSnapshot(to: number, changed = false) {
    const emu = this.hooks.emu();
    if (!emu || !this.started) return;
    if (this.sending.has(to)) {
      if (changed) this.sendAgain.add(to);
      return;
    }
    this.sentAt.set(to, performance.now());
    this.sending.add(to);
    try {
      await this.snapshotTo(to, emu);
    } finally {
      this.sending.delete(to);
      if (this.sendAgain.delete(to) && this.members.has(to)) void this.sendSnapshot(to);
    }
  }

  private async snapshotTo(to: number, emu: Emulator) {
    let frame = this.frame;
    let state: Uint8Array | Promise<Uint8Array>;
    if (this.rollback && this.frontier < this.frame && this.frame - this.frontier < RING) {
      // Of the last frame every input of which is known (the frames since
      // ran on predictions), and back to where it was.
      frame = this.frontier;
      emu.rewindLoad(frame % RING);
      state = emu.saveState();
      this.rerun(emu, frame, false);
    } else state = emu.saveState();
    const cards = [0, 1].map((slot) => emu.memoryCard?.(slot) ?? new Uint8Array());
    const pending: [number, number, Packet][] = [];
    for (const [f, set] of this.inputs) if (f >= frame) for (const [id, p] of set) pending.push([id, f, p]);
    const epoch = this.epoch;
    // The PS2's state is the machine's now, its GS memory read back from
    // where it is drawn (a promise); the cards gzipped too (8 MiB each).
    const gz = await this.hooks.gzip(await Promise.resolve(state));
    const gzCards = await Promise.all(cards.map((c) => (c.length ? this.hooks.gzip(c) : Promise.resolve(c))));
    if (epoch !== this.epoch) return;
    const w = new Writer().u8(SNAPSHOT).u8(epoch & 0xff).u32(frame).u16(pending.length);
    for (const [id, f, p] of pending) {
      w.u8(id);
      writePacket(w, f, p);
    }
    // Who runs the game: those whose input to wait for.
    const players = [...this.members].filter(([, m]) => m.playing).map(([id]) => id);
    w.u8(players.length);
    players.forEach((id) => w.u8(id));
    w.u32(gz.length).bytes(gz);
    for (const c of gzCards) w.u32(c.length).bytes(c);
    this.sendBinary(to, w.done());
  }

  private store(id: number, frame: number, p: Packet) {
    let set = this.inputs.get(frame);
    if (!set) this.inputs.set(frame, (set = new Map()));
    if (!set.has(id)) set.set(id, p);
    if (id === this.host && frame > this.latestHost) this.latestHost = frame;
    if (frame > (this.lastReal.get(id)?.[0] ?? -1)) this.lastReal.set(id, [frame, p]);
  }

  private async onBinary(view: DataView) {
    const r = new Reader(view);
    r.u8(); // to
    const from = r.u8();
    const kind = r.u8();
    // Of an earlier epoch: another game, or another host's.
    if (r.u8() !== (this.epoch & 0xff)) return;
    switch (kind) {
      case INPUT: {
        const [frame, p] = readPacket(r);
        this.onInput(from, frame, p, r.left >= 4 ? r.u32() : null);
        break;
      }
      case INPUTS: {
        const at = r.u32();
        const count = r.u8();
        for (let k = 0; k < count; k++) {
          const [frame, p] = readPacket(r);
          this.onInput(from, frame, p, k === count - 1 ? at : null);
        }
        break;
      }
      case CHECK: {
        const frame = r.u32();
        const sum = r.u32();
        this.check(frame, from, sum);
        break;
      }
      case SNAPSHOT: {
        const epoch = this.epoch;
        // (One after the other: the last one sent is the one to keep.)
        const newest = ++this.states;
        this.loads = this.loads.then(() => (epoch === this.epoch ? this.load(r, newest) : undefined)).catch(() => undefined);
        await this.loads;
        break;
      }
      case CARTRIDGE:
        if (this.isHost) {
          const id = r.u32();
          const save = r.left ? await this.hooks.gzip(r.bytes(r.left).slice(), true) : new Uint8Array();
          this.hooks.onCartridge?.(id, save);
        }
        break;
    }
  }

  /** An input (over the WebSocket, or in a datagram: the same one may come
   * twice, the first counts), and its sender's frame then (rollback). */
  private onInput(from: number, frame: number, p: Packet, at: number | null) {
    // Without its sound: the WebSocket's copy, which has it, counts.
    if (p.partial) return;
    if (this.rollback) {
      const last = this.remoteFrames.get(from);
      if (at !== null && (!last || at >= last.frame)) this.remoteFrames.set(from, { frame: at, at: performance.now() });
      this.storeLate(from, frame, p);
    } else if (!this.started || frame >= this.frame) this.store(from, frame, p);
    // Far behind (the tab was hidden): ask for the state.
    if (from === this.host && this.started && frame - this.frame > TOO_FAR_BEHIND) this.askForState(this.host, "behind");
  }

  /** Rollback: an input, maybe for a frame run already on a prediction. */
  private storeLate(id: number, frame: number, p: Packet) {
    if (this.started && frame < this.frame - HISTORY) return;
    this.store(id, frame, p);
    if (!this.started || frame >= this.frame) return;
    const used = this.used.get(frame);
    if (!used?.predicted.has(id)) return;
    if (samePacket(used.set.get(id)!, p)) {
      used.predicted.delete(id);
      return;
    }
    if (frame <= this.frame - RING) {
      // Too far back to go (cannot happen while the window holds).
      this.askForState(this.authority(frame), "drift");
      return;
    }
    this.rollbackFrom = Math.min(this.rollbackFrom ?? frame, frame);
  }

  /** Rollback: a member's input at a frame, or its prediction. */
  private predict(id: number, frame: number, ports: Ports): Packet {
    const known = this.inputs.get(frame)?.get(id);
    if (known) return known;
    const last = this.lastReal.get(id);
    // A press of Analog is not repeated.
    return last ? { ...last[1], analog: false } : { ...NEUTRAL, ports };
  }

  /** Rollback: the inputs frame `f` runs with, known or predicted. */
  private inputsFor(f: number): Used {
    const real = this.inputs.get(f);
    const set = new Map(real ?? []);
    const predicted = new Set<number>();
    let host = set.get(this.host);
    if (!host) {
      host = this.predict(this.host, f, this.ports);
      set.set(this.host, host);
      predicted.add(this.host);
    }
    for (const id of owners(host.ports)) {
      if (set.has(id) || this.members.get(id)?.playing !== true) continue;
      set.set(id, this.predict(id, f, host.ports));
      predicted.add(id);
    }
    return { set, predicted };
  }

  /** Rollback: runs frame `f` with the inputs known (or predicted) now,
   * for real (`live`: shown, heard) or again. */
  private runAt(emu: Emulator, f: number, live: boolean) {
    const used = this.inputsFor(f);
    this.used.set(f, used);
    this.apply(emu, used.set);
    if (live) this.hooks.runFrame();
    else {
      emu.runFrame();
      emu.takeAudio();
    }
  }

  /** Rollback: runs the frames from `from` to the current one again, the
   * machine being at `from`'s start (its state kept already). */
  private rerun(emu: Emulator, from: number, count = true) {
    const started = performance.now();
    try {
      for (let f = from; f < this.frame; f++) {
        if (f > from) emu.rewindSave(f % RING);
        if (f >= this.frame - DRAWN_AGAIN) emu.redrawScaled?.();
        this.runAt(emu, f, false);
      }
    } finally {
      emu.holdScaled?.(false);
    }
    if (count) this.replayed += this.frame - from;
    this.hooks.spent?.(performance.now() - started);
  }

  /** Rollback: moves the frontier past the frames whose inputs are all
   * known. A member gone is not waited for: its predictions stand. */
  private advanceFrontier() {
    while (this.frontier < this.frame) {
      const used = this.used.get(this.frontier);
      if (used) {
        for (const id of used.predicted) {
          if (id !== this.host && this.members.get(id)?.playing !== true) used.predicted.delete(id);
        }
        if (used.predicted.size) break;
      }
      this.frontier++;
    }
  }

  /** Rollback: this member runs ahead of the players (by its estimate of
   * their frame now): let a frame go by, now and then. */
  private shouldIdle(): boolean {
    if (this.frame - this.idledAt < IDLE_EVERY) return false;
    const emu = this.hooks.emu();
    const frameMs = 1000 / (emu?.isPal ? 50 : 60);
    const mine = median(this.rtts) ?? 0;
    const now = performance.now();
    let lead = -Infinity;
    for (const id of new Set([this.host, ...owners(this.ports)])) {
      const r = this.remoteFrames.get(id);
      if (id === this.me || !r || this.members.get(id)?.playing !== true) continue;
      const oneWay = (mine + (this.members.get(id)?.rtt ?? mine)) / 2;
      lead = Math.max(lead, this.frame - (r.frame + (now - r.at + oneWay) / frameMs));
    }
    if (lead < LEAD) return false;
    this.idledAt = this.frame;
    return true;
  }

  /** Rollback: sends the checksums of the states now final. */
  private sendChecks(emu: Emulator, f: number) {
    const upTo = Math.min(this.frontier, f);
    for (let k = Math.max(this.checkedUpTo + 1, f - RING + 1); k <= upTo; k++) {
      if (k % CHECK_EVERY !== 0) continue;
      const sum = emu.rewindChecksum(k % RING);
      if (sum === undefined) continue;
      this.sendBinary(EVERYONE, new Writer().u8(CHECK).u8(this.epoch & 0xff).u32(k).u32(sum).done());
      this.check(k, this.me, sum);
    }
    this.checkedUpTo = Math.max(this.checkedUpTo, upTo);
  }

  private askForState(to: number, reason: "behind" | "drift") {
    const now = performance.now();
    if (now - this.resyncAskedAt < 5000) return;
    this.resyncAskedAt = now;
    this.sendText({ type: "resync", to, reason, epoch: this.epoch });
  }

  /** Loads another member's state: to start, or to resynchronise. */
  private async load(r: Reader, newest: number) {
    const frame = r.u32();
    const count = r.u16();
    const pending: [number, number, Packet][] = [];
    for (let i = 0; i < count; i++) {
      const id = r.u8();
      const [f, p] = readPacket(r);
      pending.push([id, f, p]);
    }
    const players = Array.from({ length: r.u8() }, () => r.u8());
    const gz = r.bytes(r.u32());
    const gzCards = [0, 1].map(() => r.bytes(r.u32()));
    const emu = this.hooks.emu();
    if (!emu) return;
    const epoch = this.epoch;
    const state = await this.hooks.gzip(gz, true);
    const cards = await Promise.all(gzCards.map((c) => (c.length ? this.hooks.gzip(c, true) : Promise.resolve(c))));
    await this.hooks.ready?.();
    // A change while it was unpacked: no longer the room's game.
    if (epoch !== this.epoch || this.state === "ended") return;
    // The host's cards first: the state carries where each card was in
    // its conversation with the console, onto the cards in the slots.
    cards.forEach((c, slot) => {
      if (c.length) emu.insertMemoryCard?.(slot, c);
    });
    for (const since = performance.now(); ; ) {
      try {
        emu.loadState(state);
        break;
      } catch (e) {
        // Of a console linked just now, whose cartridge this computer is
        // still to hear of or to get: a little later, or the next state.
        if (!emu.linked || performance.now() - since > LACKS_MOST) {
          this.flash(`The host's game could not be loaded: ${e instanceof Error ? e.message : String(e)}`);
          return;
        }
        await new Promise((done) => setTimeout(done, 50));
        await this.hooks.ready?.();
        if (epoch !== this.epoch || this.ended || newest !== this.states) return;
      }
    }
    for (const [id, f, p] of pending) this.store(id, f, p);
    for (const [id, m] of this.members) m.playing = id === this.me || players.includes(id);
    this.checks.clear();
    this.checkFloor = frame;
    this.resyncAskedAt = 0;
    this.used.clear();
    this.rollbackFrom = null;
    this.frontier = frame;
    this.checkedUpTo = frame - 1;
    if (!this.started) {
      this.frame = frame;
      this.nextSend = frame;
      this.started = true;
      for (const f of this.inputs.keys()) if (f < frame) this.inputs.delete(f);
      this.sendText({ type: "playing", epoch: this.epoch });
      const me = this.members.get(this.me);
      if (me) me.playing = true;
      this.setState("playing", "");
      this.hooks.onStarted?.();
      return;
    }
    if (this.rollback) {
      if (frame < this.frame) {
        emu.rewindSave(frame % RING);
        this.rerun(emu, frame);
      } else this.frame = frame;
      this.nextSend = Math.max(this.nextSend, this.frame);
      this.flash(`Got the game's state again, at frame ${frame}.`);
      return;
    }
    // Ahead of the state: replay the frames already run on it.
    for (let f = frame; f < this.frame; f++) {
      const set = this.history.get(f);
      if (!set) break;
      this.apply(emu, set);
      emu.runFrame();
      emu.takeAudio();
    }
    // Behind it: skip ahead. Inputs not sent yet are sent by step().
    if (this.frame < frame) {
      for (const f of this.inputs.keys()) if (f < frame) this.inputs.delete(f);
      this.frame = frame;
    }
    this.flash(`Got the game's state again, at frame ${frame}.`);
  }

  /** Runs the next frame if the inputs it needs are known. False when stalled. */
  step(): boolean {
    this.idled = false;
    const emu = this.hooks.emu();
    if (!this.started || !emu) return false;
    const f = this.frame;
    this.sendInputs(f);
    if (this.rollback) return this.stepRollback(emu, f);
    const set = this.inputs.get(f);
    const host = set?.get(this.host);
    // Members who left (the room, or the game) send nothing more: their
    // controllers go idle.
    const missing = host
      ? owners(host.ports).filter((id) => !set!.has(id) && this.members.get(id)?.playing === true)
      : [this.host];
    if (!set || missing.length) {
      const now = performance.now();
      if (!this.stalledSince) this.stalledSince = now;
      else if (now - this.stalledSince > 500 && this.state === "playing") {
        this.waitingFor = missing.map((id) => this.name(id));
        this.setState("stalled");
      }
      return false;
    }
    this.stalledSince = 0;
    if (this.state === "stalled") {
      this.waitingFor = [];
      this.setState("playing");
    }
    this.inputs.delete(f);
    this.history.set(f, set);
    this.history.delete(f - HISTORY);
    this.apply(emu, set);
    this.hooks.runFrame();
    this.frame = f + 1;
    if (f % CHECK_EVERY === 0) {
      const sum = emu.stateChecksum();
      this.sendBinary(EVERYONE, new Writer().u8(CHECK).u8(this.epoch & 0xff).u32(f).u32(sum).done());
      this.check(f, this.me, sum);
    }
    return true;
  }

  /** Host: takes a member's controllers back. */
  private letGo(id: number) {
    // (They may come back at once, for a state of their own.)
    this.sentAt.delete(id);
    if (!this.isHost || !this.wantedPorts.some((ids) => ids.includes(id))) return;
    this.wantedPorts = this.wantedPorts.map((ids) => ids.filter((x) => x !== id)) as Ports;
    // Freed, not kept free by the host: for who comes next.
    this.autoAssigned = false;
  }

  /** The host's word on who holds the controllers: only those who run the
   * game. One still getting the state would hold it, in its own machine,
   * for frames the others ran without it, and drift apart. */
  private givenPorts(): Ports {
    if (!this.isHost) return [[], [], [], []];
    return this.wantedPorts.map((ids) => ids.filter((id) => this.members.get(id)?.playing === true)) as Ports;
  }

  /** Sends this member's input for the frames up to `f` + its delay. */
  private sendInputs(f: number) {
    let sent = false;
    while (this.nextSend <= f + this.delay) {
      const p: Packet = {
        buttons: this.input.buttons,
        axes: [...this.input.axes],
        analog: this.pendingAnalog,
        ports: this.givenPorts(),
        sound: this.sound(),
      };
      this.pendingAnalog = false;
      this.store(this.me, this.nextSend, p);
      const w = new Writer().u8(INPUT).u8(this.epoch & 0xff);
      writePacket(w, this.nextSend, p);
      // Rollback: this member's frame, for the others to keep in step.
      if (this.rollback) w.u32(f);
      this.sendBinary(EVERYONE, w.done());
      this.sent.push([this.nextSend, p]);
      if (this.sent.length > BUNDLE) this.sent.shift();
      this.nextSend++;
      sent = true;
    }
    if (sent && this.hooks.sendDatagram) {
      const w = new Writer().u8(EVERYONE).u8(0).u8(INPUTS).u8(this.epoch & 0xff).u32(f).u8(this.sent.length);
      for (const [frame, p] of this.sent) writePacket(w, frame, p, false);
      this.hooks.sendDatagram(w.done());
    }
  }

  /** This member's microphones for one frame (none without any): one
   * channel when both sides are the same. */
  private sound(): Packet["sound"] {
    const frames = Math.round(SOUND_RATE / (this.hooks.emu()?.isPal ? 50 : 60));
    const both = this.hooks.takeSound?.(frames);
    // Without a controller, nobody hears it (see `sing`): not sent.
    const ports = this.isHost ? this.wantedPorts : this.ports;
    if (!both || !ports.some((ids) => ids.includes(this.me))) return null;
    let same = true;
    for (let i = 0; i < both.length && same; i += 2) same = both[i] === both[i + 1];
    if (!same) return { channels: 2, samples: both };
    return { channels: 1, samples: both.filter((_, i) => i % 2 === 0) };
  }

  /** The microphones' samples for a frame, from its inputs (see above):
   * none when nobody owning a controller sent any. */
  private sing(emu: Emulator, set: Map<number, Packet>, ports: Ports) {
    const sides = ports.slice(0, 2).map((ids, side) => {
      const parts = ids.flatMap((id) => {
        const sound = set.get(id)?.sound;
        if (!sound) return [];
        const { channels, samples } = sound;
        const frames = samples.length / channels;
        const both = ports[0].includes(id) && ports[1].includes(id);
        // One channel, or this side's of two for an owner of both, or two mixed.
        return [
          Int16Array.from({ length: frames }, (_, i) =>
            channels === 1 ? samples[i]! : both ? samples[2 * i + side]! : (samples[2 * i]! + samples[2 * i + 1]!) >> 1,
          ),
        ];
      });
      return parts;
    });
    const frames = Math.max(0, ...sides.flat().map((s) => s.length));
    if (!frames) return;
    const out = new Int16Array(frames * 2);
    sides.forEach((parts, side) => {
      for (const s of parts) {
        for (let i = 0; i < s.length; i++) out[2 * i + side] = Math.max(-32768, Math.min(32767, out[2 * i + side]! + s[i]!));
      }
    });
    emu.microphoneSamples?.(SOUND_RATE, out);
  }

  /** Rollback: corrects the frames run on predictions that were wrong,
   * then runs the next one unless the oldest input missing is too far
   * back (or this member runs ahead). False when no frame ran. */
  private stepRollback(emu: Emulator, f: number): boolean {
    if (this.rollbackFrom !== null) {
      const from = this.rollbackFrom;
      this.rollbackFrom = null;
      try {
        emu.rewindLoad(from % RING);
        this.rerun(emu, from);
      } catch {
        this.askForState(this.authority(from), "drift");
      }
    }
    this.advanceFrontier();
    if (f - this.frontier >= MAX_ROLLBACK) {
      const now = performance.now();
      if (!this.stalledSince) this.stalledSince = now;
      else if (now - this.stalledSince > 500 && this.state === "playing") {
        this.waitingFor = [...(this.used.get(this.frontier)?.predicted ?? [])].map((id) => this.name(id));
        this.setState("stalled");
      }
      return false;
    }
    this.stalledSince = 0;
    if (this.state === "stalled") {
      this.waitingFor = [];
      this.setState("playing");
    }
    if (this.shouldIdle()) {
      this.idled = true;
      return false;
    }
    emu.rewindSave(f % RING);
    this.sendChecks(emu, f);
    this.runAt(emu, f, true);
    this.frame = f + 1;
    // A frame whose inputs were all known moves the frontier at once.
    this.advanceFrontier();
    this.inputs.delete(f - HISTORY);
    this.used.delete(f - RING);
    return true;
  }

  /** Sets the controllers from their owners' input. */
  private apply(emu: Emulator, set: Map<number, Packet>) {
    const ports = set.get(this.host)!.ports;
    if (JSON.stringify(ports) !== JSON.stringify(this.ports)) {
      this.ports = ports;
      this.report();
    }
    // (The third and fourth: of consoles linked, or of games for four.)
    ports.slice(0, emu.linked ? PORTS : 2).forEach((ids, port) => {
      const from = ids.map((id) => set.get(id)).filter((p): p is Packet => p !== undefined);
      const buttons = from.reduce((m, p) => m | p.buttons, 0);
      // Shared controller: each stick axis follows whoever pushes it furthest.
      const axes = [0, 1, 2, 3].map((i) =>
        from.reduce((best, p) => (Math.abs(p.axes[i]! - 128) > Math.abs(best - 128) ? p.axes[i]! : best), 128),
      ) as Axes;
      emu.setButtons(port, buttons);
      emu.setAxes?.(port, axes[0], axes[1], axes[2], axes[3]);
      if (from.some((p) => p.analog)) emu.pressAnalogButton?.(port);
    });
    this.sing(emu, set, ports);
  }

  /** Who has the last word on the machine's state at a frame: the host if
   * it has a controller, else the owner of the first controller, then of
   * the second, else the host. */
  private authority(frame: number): number {
    const ports = (this.rollback ? this.used.get(frame)?.set : this.history.get(frame))?.get(this.host)?.ports ?? this.ports;
    const list = owners(ports).filter((id) => this.members.get(id)?.playing);
    return list.includes(this.host) ? this.host : (list[0] ?? this.host);
  }

  private check(frame: number, id: number, sum: number) {
    if (frame < this.checkFloor) return;
    let sums = this.checks.get(frame);
    if (!sums) this.checks.set(frame, (sums = new Map()));
    sums.set(id, sum);
    for (const f of this.checks.keys()) if (f < frame - 4 * CHECK_EVERY) this.checks.delete(f);
    const authority = this.authority(frame);
    if (authority === this.me) return;
    const mine = sums.get(this.me);
    const theirs = sums.get(authority);
    if (mine === undefined || theirs === undefined || mine === theirs) return;
    this.flash(`Drifted apart from ${this.name(authority)} at frame ${frame}: asking for their state.`);
    this.askForState(authority, "drift");
  }
}
