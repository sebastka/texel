// The netplay room, in the page: its connection, its members and chat, and
// the game it plays (none while the host chooses one). It outlives pages:
// the host browses the library in it, and the others follow the games the
// host starts. While a game runs, the player's worker runs it in step
// (netplay.ts): the room relays the game's messages, both ways.
//
// Where the server offers it (an administrators' setting), inputs also go
// as datagrams, over a WebTransport session next to the WebSocket: they
// come sooner when packets are lost (see the server's webtransport.rs).

import type { CartridgeConsole, DiscConsole } from "./api";
import { record, recordRoom, TOLD } from "./diagnostics";
import { type PeerStatus, Peers } from "./peers";
import { type ChatLine, type CodeSet, type Ports, type RoomSnapshot, type SplitView, hostAlone, sharedNow } from "./protocol";

export interface RoomMember {
  id: number;
  name: string;
  /** Signed in: may take over as the host. */
  registered: boolean;
  /** Round trip to the server, in ms. */
  rtt: number | null;
}

export interface RoomGame {
  game: string;
  bios: string;
  /** The cheat and patch codes the host plays with: everyone's. */
  codes?: CodeSet | null;
  /** A disc each member supplies from their computer (`game` is its
   * hash), rather than the library's; `bios` then a server's id or
   * `local:<hash>`, each member's own. */
  local?: LocalIdentity | null;
  /** The members' consoles linked to the host's. */
  links?: LinkedConsole[];
}

/** A member's console, and its cartridge. */
export interface LinkedConsole {
  id: number;
  /** Whose: it goes with them. */
  by: number;
  /** Empty: it has none. */
  game: string;
  local: LocalIdentity | null;
}

/** A local disc, as a room describes it to its members (the server keeps
 * these fields only). */
export interface LocalIdentity {
  console: DiscConsole | CartridgeConsole;
  title: string | null;
  serial: string | null;
  size: number;
  hash: string;
  /** The BIOS's file name, when it is the members' own. */
  biosName: string | null;
}

/** The room's game, from a server message. */
function gameOf(msg: Record<string, unknown>): RoomGame | null {
  if (typeof msg.game !== "string") return null;
  return {
    game: msg.game,
    bios: String(msg.bios),
    codes: (msg.codes as CodeSet | null) ?? null,
    local: (msg.local as LocalIdentity | null) ?? null,
    links: (msg.links as LinkedConsole[] | undefined) ?? [],
  };
}

export interface RoomEvents {
  /** Anything shown changed. */
  change: () => void;
  chat: (line: ChatLine) => void;
  /** In the room: this member and the room's state are known. */
  welcome: () => void;
  /** The host started a game, or stopped it (null). */
  game: (game: RoomGame | null) => void;
  /** A member linked a console, or one is gone (`RoomGame.links`). */
  link: () => void;
  /** Another member hosts now (this one, maybe). */
  host: () => void;
  /** The host changed the room's settings; `restarted`: rollback changed
   * during a game, a new epoch (from `previousEpoch`): the running game's
   * session starts again. */
  settings: (previousEpoch: number, restarted: boolean) => void;
  /** Out of the room, and why. */
  end: (why: string) => void;
}

/** Netplay's datagrams: not offered (or no WebTransport here), opening,
 * open, or failed (UDP blocked, maybe: the WebSocket carries everything,
 * and the session is tried again now and then). */
export type Datagrams = "off" | "opening" | "on" | "failed";

/** After each datagram session that did not open, or was lost, in a row:
 * how long before the next one (then the last of these, as long as the
 * room offers it). */
const DATAGRAMS_AFTER_MS = [3_000, 10_000, 30_000, 60_000, 180_000];
/** A session not open after this did not open. */
const DATAGRAMS_WITHIN_MS = 25_000;
/** One that lasted this long worked: the waits start over. */
const DATAGRAMS_LASTED_MS = 30_000;

/** The ways the others' inputs come. */
type Way = "server" | "datagram" | "direct";
/** netplay.ts's messages with inputs: one, and the last few. */
const INPUT = 1;
const INPUTS = 4;

const median = (xs: number[]) => (xs.length ? [...xs].sort((a, b) => a - b)[xs.length >> 1]! : null);

export function wsUrl(path: string): string {
  const url = new URL(path, location.href);
  url.protocol = url.protocol === "https:" ? "wss:" : "ws:";
  return url.href;
}

export class Room {
  private readonly ws: WebSocket;
  state: "connecting" | "open" | "ended" = "connecting";
  code: string | null = null;
  me: number | null = null;
  host = 0;
  /** Counts the changes of game and host (see netplay.ts). */
  epoch = 0;
  game: RoomGame | null = null;
  readonly members = new Map<number, RoomMember>();
  /** Who has the controllers, as the host set them (or the game ran them). */
  ports: Ports = hostAlone(0);
  assigned = false;
  view: SplitView = null;
  /** Members run ahead and go back on a late input (see netplay.ts): the
   * host's setting. */
  rollback = false;
  /** Too many consoles are linked for it: off until fewer are. */
  rollbackHeld = false;
  /** Inputs go as datagrams too (the host's setting), and whether the
   * server listens for them at all. */
  datagramsOn = false;
  datagramsAvailable = false;
  /** Inputs go straight to the other members too (WebRTC, the host's
   * setting), and whether the server offers it to this room. */
  directOn = false;
  directAvailable = false;
  private ice: RTCIceServer[] = [];
  private peers: Peers | null = null;
  /** Opened while visitors were allowed: one takes over a room without a
   * library game when no member has an account (as the server picks). */
  visitors = false;
  datagrams: Datagrams = "off";
  private transport: WebTransport | null = null;
  /** Where the server takes this member's session, while the room has
   * datagrams on; the sessions that failed in a row, and the next one. */
  private datagramOffer: { port: number; path: string } | null = null;
  private datagramFailures = 0;
  private datagramTimer: ReturnType<typeof setTimeout> | undefined;
  private datagramWriter: WritableStreamDefaultWriter<Uint8Array> | null = null;
  private rtts: number[] = [];
  /** Recorded (diagnostics.ts): the newest input frame seen of each member
   * (and the epoch it is of), and by which way each came first. */
  private recorded = false;
  private newest = new Map<number, { epoch: number; frame: number }>();
  private firsts: Record<Way, number> = { server: 0, datagram: 0, direct: 0 };
  private readonly timers: ReturnType<typeof setInterval>[] = [];
  private leaving = false;
  /** Where the game's messages go: the running game's player. */
  relay: ((data: string | ArrayBuffer) => void) | null = null;

  constructor(
    url: string,
    private readonly on: RoomEvents,
  ) {
    this.ws = new WebSocket(url);
    this.ws.binaryType = "arraybuffer";
    this.ws.onopen = () => {
      // The server drops members silent for long: a ping a second.
      // Stamped with a clock the worker shares (its own performance.now()
      // starts when it does): it reads the replies too (see netplay.ts).
      const ping = () => this.sendText({ type: "ping", t: sharedNow() });
      ping();
      this.timers.push(setInterval(ping, 1000));
      this.timers.push(
        setInterval(() => {
          const mine = median(this.rtts);
          if (mine !== null) this.sendText({ type: "rtt", ms: Math.round(mine) });
        }, 2000),
      );
    };
    this.ws.onmessage = (e: MessageEvent<string | ArrayBuffer>) => {
      if (typeof e.data === "string") this.onText(e.data);
      else {
        this.came("server", e.data);
        this.relay?.(e.data);
      }
    };
    this.ws.onclose = (e) => {
      if (!this.leaving && this.state === "open") record("room-lost", { code: e.code, reason: e.reason, online: navigator.onLine });
      this.end(this.leaving ? "" : "The connection to the room was lost.");
    };
    window.addEventListener("pagehide", this.onPageHide);
    window.addEventListener("online", this.onOnline);
  }

  /** Leaving the page (it may stay frozen in the back/forward cache):
   * leave the room, so that the others know. */
  private onPageHide = () => this.leave();

  /** The network is back: no wait for the next datagram session. */
  private onOnline = () => {
    if (this.datagrams === "failed") void this.openDatagrams();
  };

  get isHost(): boolean {
    return this.me !== null && this.me === this.host;
  }

  get hostName(): string {
    return this.members.get(this.host)?.name ?? "The host";
  }

  /** Who takes over when the host leaves: the first other member signed
   * in; else, in a room open to visitors without a library game, the
   * first other member (as the server picks). */
  get heir(): RoomMember | undefined {
    const others = [...this.members.values()].sort((a, b) => a.id - b.id).filter((m) => m.id !== this.host);
    const library = this.game !== null && !this.game.local;
    return others.find((m) => m.registered) ?? (this.visitors && !library ? others[0] : undefined);
  }

  /** What a player needs to run the room's game. */
  snapshot(): RoomSnapshot {
    return {
      me: this.me ?? 0,
      host: this.host,
      epoch: this.epoch,
      members: [...this.members.values()].map((m) => ({ ...m, rtt: m.id === this.me ? median(this.rtts) : m.rtt })),
      ports: this.ports,
      assigned: this.assigned,
      view: this.view,
      rollback: this.rollback,
    };
  }

  /** Host: plays this game, or none (everyone follows). */
  load(game: RoomGame | null) {
    if (!this.isHost) return;
    this.sendText({ type: "load", game: game?.game ?? null, bios: game?.bios ?? null, codes: game?.codes ?? null, local: game?.local ?? null });
  }

  /** Links this member's console, with its cartridge, to the host's. */
  link(cartridge: { game: string; local: LocalIdentity | null }) {
    this.sendText({ type: "link", ...cartridge });
  }

  /** Takes a linked console away: the host may anyone's, others theirs. */
  unlink(id: number) {
    this.sendText({ type: "link", game: null, id });
  }

  /** This member left the game (not the room): nobody waits for it. */
  idle() {
    this.sendText({ type: "idle", epoch: this.epoch });
  }

  say(text: string) {
    this.sendText({ type: "chat", text });
  }

  /** Host: who has the controllers (the running game gets them too). */
  setPorts(ports: Ports) {
    this.ports = ports;
    this.assigned = true;
    this.on.change();
  }

  /** Host: split screen, for everyone. */
  setView(view: SplitView) {
    this.view = view;
    this.sendText({ type: "view", view });
    this.on.change();
  }

  /** Host: the room's settings (either may be left out). */
  setSettings(settings: { rollback?: boolean; datagrams?: boolean; direct?: boolean }) {
    if (this.isHost) this.sendText({ type: "settings", ...settings });
  }

  /** A message from the running game. */
  send(data: string | Uint8Array) {
    if (this.recorded && typeof data === "string" && data.startsWith('{"type":"resync"')) {
      const { to, reason } = JSON.parse(data) as { to: number; reason: string };
      record(reason === "drift" ? "desync" : "behind", { asked: to });
    }
    if (this.ws.readyState === WebSocket.OPEN) this.ws.send(data as string | Uint8Array<ArrayBuffer>);
  }

  /** A datagram from the running game: lost when there is no session. */
  sendDatagram(data: Uint8Array) {
    void this.datagramWriter?.write(data).catch(() => {});
    this.peers?.send(data);
  }

  /** A member's direct connection (null: none, or this member). */
  peerStatus(id: number): PeerStatus | null {
    return this.peers?.status(id) ?? null;
  }

  /** Direct connections open, of how many (null: off). */
  get direct(): { open: number; relayed: number; total: number } | null {
    return this.peers?.counts ?? null;
  }

  /** Opens or closes the direct connections, as the room's setting says. */
  private syncPeers() {
    const on = this.directOn && this.state === "open" && this.me !== null && typeof RTCPeerConnection !== "undefined";
    if (!on) {
      this.peers?.close();
      this.peers = null;
      return;
    }
    this.peers ??= new Peers(
      this.me!,
      this.ice,
      (s) => this.sendText(s),
      (data) => {
        this.came("direct", data);
        this.relay?.(data);
      },
      () => this.on.change(),
      () => this.sendText({ type: "ice" }),
    );
    this.peers.sync(this.members.keys());
  }

  /** Recorded: which way brings the others' inputs first. */
  private came(way: Way, data: ArrayBuffer) {
    if (!this.recorded || data.byteLength < 13) return;
    const v = new DataView(data);
    const [from, kind, epoch] = [v.getUint8(1), v.getUint8(2), v.getUint8(3)];
    // The last few inputs follow each other: the first one's frame is
    // after the sender's own and their count.
    const frame = kind === INPUT ? v.getUint32(4) : kind === INPUTS ? v.getUint32(9) + v.getUint8(8) - 1 : null;
    if (frame === null) return;
    const last = this.newest.get(from);
    const next = last?.epoch === epoch ? frame - last.frame : 1;
    if (next <= 0) return;
    this.firsts[way] += next;
    this.newest.set(from, { epoch, frame });
  }

  /** Recorded: the connection as it is, every 15 s. */
  private async sumUp() {
    const { firsts } = this;
    this.firsts = { server: 0, datagram: 0, direct: 0 };
    const direct = (await this.peers?.summary()) ?? null;
    const rtts = this.rtts;
    record("connection", {
      rtt: rtts.length ? Math.round(median(rtts)!) : null,
      rttWorst: rtts.length ? Math.round(Math.max(...rtts)) : null,
      datagrams: this.datagrams,
      direct,
      ...(firsts.server + firsts.datagram + firsts.direct ? { inputsFirstBy: firsts } : {}),
    });
  }

  /** The server offers a datagram session (the host turned them on). */
  private offerDatagrams(offer: { port: number; path: string }) {
    this.datagramOffer = offer;
    this.datagramFailures = 0;
    void this.openDatagrams();
  }

  /** Opens the datagram session the server offers, if this browser can;
   * again when it fails or is lost (another network, a VPN turned on). */
  private async openDatagrams() {
    const offer = this.datagramOffer;
    if (!offer || this.transport || this.state === "ended" || typeof WebTransport === "undefined") return;
    clearTimeout(this.datagramTimer);
    // Tried again: still shown as failed until it opens.
    if (this.datagrams === "off") {
      this.datagrams = "opening";
      this.on.change();
    }
    let transport: WebTransport | null = null;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let openedAt: number | null = null;
    let error: unknown = null;
    // This session is still the room's: not closed on purpose, nor replaced.
    const current = () => this.transport === transport && this.datagramOffer === offer && this.state !== "ended";
    try {
      transport = new WebTransport(`https://${location.hostname}:${offer.port}${offer.path}`);
      this.transport = transport;
      timer = setTimeout(() => transport?.close(), DATAGRAMS_WITHIN_MS);
      await transport.ready;
      clearTimeout(timer);
      if (!current()) {
        transport.close();
        return;
      }
      openedAt = performance.now();
      this.datagramWriter = transport.datagrams.writable.getWriter();
      this.datagrams = "on";
      record("datagrams-open", this.datagramFailures ? { failures: this.datagramFailures } : {});
      this.on.change();
      void this.readDatagrams(transport);
      // Not the end of the reading: once the session is lost, Firefox
      // leaves a read waiting for ever.
      await transport.closed;
    } catch (e) {
      // Refused (the page's policy, the server), UDP blocked, or lost: the
      // WebSocket carries everything anyway; the console says why.
      error = e;
    }
    clearTimeout(timer);
    // Closed on purpose, or replaced: the room's state is not this one's.
    if (!current()) return;
    this.datagramWriter = null;
    this.transport = null;
    this.datagrams = "failed";
    if (openedAt !== null && performance.now() - openedAt >= DATAGRAMS_LASTED_MS) this.datagramFailures = 0;
    // The first of a row is told, not each try after it.
    if (this.datagramFailures === 0) {
      const what = openedAt === null ? "did not open" : "was lost";
      console.warn(`Netplay's datagram session ${what} (inputs go over the WebSocket; it is tried again):`, error ?? "closed");
      record("datagrams-failed", { opened: openedAt !== null });
    }
    const wait = DATAGRAMS_AFTER_MS[Math.min(this.datagramFailures, DATAGRAMS_AFTER_MS.length - 1)]!;
    this.datagramFailures += 1;
    this.datagramTimer = setTimeout(() => void this.openDatagrams(), wait);
    this.on.change();
  }

  /** The others' datagrams, for as long as this session is the room's. */
  private async readDatagrams(transport: WebTransport) {
    try {
      const reader = transport.datagrams.readable.getReader();
      for (;;) {
        const { value, done } = await reader.read();
        if (done || this.transport !== transport) return;
        const data = (value as Uint8Array).slice().buffer;
        this.came("datagram", data);
        this.relay?.(data);
      }
    } catch {
      // Lost: `closed` says so too.
    }
  }

  /** Closes the datagram session (the host turned datagrams off, or the
   * room ended). */
  private closeDatagrams() {
    const transport = this.transport;
    clearTimeout(this.datagramTimer);
    this.datagramOffer = null;
    this.transport = null;
    this.datagramWriter = null;
    this.datagrams = "off";
    try {
      transport?.close();
    } catch {
      // Closed already.
    }
  }

  leave() {
    if (this.state === "ended") return;
    this.leaving = true;
    this.end("");
  }

  private sendText(msg: object) {
    this.send(JSON.stringify(msg));
  }

  private notice(text: string) {
    this.on.chat({ from: null, name: "", text, at: Date.now() });
  }

  private name(id: number): string {
    return this.members.get(id)?.name ?? `Player ${id}`;
  }

  private end(why: string) {
    if (this.state === "ended") return;
    this.state = "ended";
    this.timers.forEach(clearInterval);
    window.removeEventListener("pagehide", this.onPageHide);
    window.removeEventListener("online", this.onOnline);
    this.ws.close();
    this.closeDatagrams();
    this.peers?.close();
    this.peers = null;
    this.relay = null;
    if (this.recorded) recordRoom(null);
    this.on.end(why);
  }

  private onText(raw: string) {
    const msg = JSON.parse(raw) as Record<string, unknown>;
    const from = typeof msg.from === "number" ? msg.from : null;
    switch (msg.type) {
      case "welcome": {
        this.state = "open";
        this.code = String(msg.code);
        this.me = Number(msg.you);
        this.host = Number(msg.host);
        this.epoch = Number(msg.epoch);
        this.rollback = msg.rollback === true;
        this.rollbackHeld = msg.rollbackHeld === true;
        this.datagramsOn = msg.datagramsOn === true;
        this.datagramsAvailable = msg.datagramsAvailable === true;
        this.directOn = msg.directOn === true;
        this.directAvailable = msg.directAvailable === true;
        this.ice = Array.isArray(msg.ice) ? (msg.ice as RTCIceServer[]) : [];
        this.visitors = msg.visitors === true;
        const dg = msg.datagrams as { port: number; path: string } | null;
        if (dg && this.datagrams === "off") this.offerDatagrams(dg);
        this.game = gameOf(msg);
        this.ports = hostAlone(this.host);
        for (const m of msg.members as { id: number; name: string; registered: boolean }[]) {
          this.members.set(m.id, { ...m, rtt: null });
        }
        for (const line of msg.chat as ChatLine[]) this.on.chat(line);
        if (typeof msg.diagnostics === "string") {
          this.recorded = true;
          recordRoom(msg.diagnostics);
          this.notice(TOLD);
          this.timers.push(setInterval(() => void this.sumUp(), 15_000));
        }
        this.syncPeers();
        this.on.welcome();
        this.on.change();
        return;
      }
      case "chat":
        this.on.chat({ from, name: String(msg.name), text: String(msg.text), at: Number(msg.at) });
        return;
      case "pong":
        if (typeof msg.t === "number") {
          this.rtts.push(sharedNow() - msg.t);
          if (this.rtts.length > 10) this.rtts.shift();
        }
        break;
      case "rtt":
        if (from !== null) {
          const m = this.members.get(from);
          if (m) m.rtt = Number(msg.ms);
        }
        break;
      case "error":
        this.notice(String(msg.text));
        break;
      // The room's settings: not the running game's (it starts again).
      case "settings": {
        const previous = this.epoch;
        const rollback = msg.rollback === true;
        const datagrams = msg.datagrams === true;
        const direct = msg.direct === true;
        const held = msg.rollbackHeld === true;
        const waits = held !== this.rollbackHeld && rollback !== this.rollback;
        const said = [
          rollback !== this.rollback && !waits ? `rollback ${rollback ? "on" : "off"}` : null,
          datagrams !== this.datagramsOn ? `datagrams ${datagrams ? "on" : "off"}` : null,
          direct !== this.directOn ? `direct connections ${direct ? "on" : "off"}` : null,
        ].filter(Boolean);
        this.rollback = rollback;
        this.rollbackHeld = held;
        this.datagramsOn = datagrams;
        this.directOn = direct;
        this.syncPeers();
        this.epoch = Number(msg.epoch);
        if (!datagrams) this.closeDatagrams();
        if (waits)
          this.notice(held ? "Three consoles or more are linked: the game waits for every input, without rollback." : "Fewer consoles are linked: rollback is on again.");
        if (said.length) this.notice(`${this.hostName} turned ${said.join(" and ")}.`);
        this.on.settings(previous, this.epoch !== previous);
        this.on.change();
        return;
      }
      // Setting up a direct connection: not the game's.
      case "rtc":
        if (from !== null) this.peers?.handle(from, msg as never);
        return;
      // A new TURN login, for the next attempts.
      case "ice":
        if (Array.isArray(msg.ice)) this.peers?.refreshed((this.ice = msg.ice as RTCIceServer[]));
        return;
      case "datagrams": {
        const session = msg.session as { port: number; path: string } | null;
        if (session && !this.datagramOffer) this.offerDatagrams(session);
        return;
      }
    }
    // The game's part of it, for the running game.
    this.relay?.(raw);
    switch (msg.type) {
      case "joined": {
        const id = Number(msg.id);
        this.members.set(id, { id, name: String(msg.name), registered: msg.registered === true, rtt: null });
        if (this.isHost && this.view) this.sendText({ type: "view", to: id, view: this.view });
        this.notice(`${String(msg.name)} joined.`);
        this.peers?.sync(this.members.keys());
        break;
      }
      case "left": {
        const id = Number(msg.id);
        this.notice(`${this.name(id)} left.`);
        this.members.delete(id);
        this.peers?.sync(this.members.keys());
        if (this.ports.some((ids) => ids.includes(id))) {
          this.ports = this.ports.map((ids) => ids.filter((x) => x !== id)) as Ports;
          // Freed, not kept free by the host: for who comes next.
          this.assigned = false;
        }
        break;
      }
      case "host":
        this.host = Number(msg.id);
        this.epoch = Number(msg.epoch);
        if (this.isHost && this.ports.every((ids) => !ids.length)) this.ports = hostAlone(this.host);
        this.notice(this.isHost ? "You are now the host." : `${this.name(this.host)} is now the host.`);
        this.on.host();
        break;
      case "game":
        this.epoch = Number(msg.epoch);
        this.game = gameOf(msg);
        this.rollback = msg.rollback === true;
        this.rollbackHeld = msg.rollbackHeld === true;
        this.on.game(this.game);
        break;
      case "link":
        if (this.game) this.game.links = (msg.links as LinkedConsole[] | undefined) ?? [];
        this.on.link();
        break;
      case "view":
        if (from === this.host) {
          const v = msg.view;
          this.view = v === "top" || v === "bottom" || v === "left" || v === "right" ? v : null;
        }
        break;
      case "closed":
        this.end("The host closed the room.");
        return;
      default:
        return;
    }
    this.on.change();
  }
}
