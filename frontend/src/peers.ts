// Netplay's direct connections: a WebRTC data channel to each other member
// of the room, unordered and never sent again, that carries the running
// game's datagrams (inputs) straight to them, besides the server's copies
// (the WebSocket's, and its datagrams'): whichever comes first counts (see
// netplay.ts). The member with the lower id makes the offer; offers,
// answers and candidates go over the room's WebSocket ("rtc" messages,
// routed by the server to one member). The ICE servers are the server's
// (STUN, and TURN with logins of a few hours, see its ice.rs).
//
// A connection that fails, or breaks, is tried again for as long as both
// are in the room, less and less often: a network may take longer once, or
// change. Each attempt has a number, so that messages of an earlier one do
// not disturb it; and each says why it failed (`Why`), to both players and,
// when recorded, to the server (diagnostics.ts).

import { record } from "./diagnostics";

/** A direct connection to a member: being set up, open straight to it or
 * through a TURN relay, or failed (the server's copies carry everything). */
export type PeerState = "connecting" | "direct" | "relayed" | "failed";

/** Why a connection failed, as the side that says so sees it:
 * - `login`: the relay refused the login the server gave;
 * - `full`: the relay gives no more connections;
 * - `blocked`: neither STUN nor the relay answered: the network lets
 *   nothing out to them, or a VPN does not (Firefox asks from the address
 *   it reaches this site with: a VPN's, when it only leads to the site);
 * - `relay`: the relay gave no way through (no answer, or in browsers that
 *   do not say, a login refused);
 * - `no-answer`: the other side's browser did not reply;
 * - `no-path`: both knew addresses to try, none got through;
 * - `broke`: it was open, and stopped;
 * - `error`: the browser refused a step. */
export type Why = "login" | "full" | "blocked" | "relay" | "no-answer" | "no-path" | "broke" | "error";

const MINE: Record<Why, string> = {
  login: "the relay refused the login",
  full: "the relay is full",
  blocked: "this network, or a VPN on this computer, blocks it",
  relay: "the relay cannot be reached from here",
  "no-answer": "their browser did not answer",
  "no-path": "no way between the two networks",
  broke: "it broke",
  error: "the browser refused",
};
const THEIRS: Partial<Record<Why, string>> = {
  login: "the relay refused their login",
  blocked: "their network, or a VPN on their computer, blocks it",
  relay: "the relay cannot be reached from their side",
  error: "their browser refused",
};

/** A signalling message, as sent to one member. */
interface Signal {
  type: "rtc";
  to: number;
  /** Which attempt it is about (the offering side counts). */
  attempt?: number;
  description?: RTCSessionDescriptionInit;
  candidate?: RTCIceCandidateInit | null;
  /** This side gave the attempt up, and why. */
  failed?: Why;
  /** Open, through this side's relay: browsers may not know the other
   * side's address for one. */
  relayed?: true;
}

/** How long a connection may take to open before it counts as failed: a
 * relay reached over TLS from another continent takes some ten round trips
 * after the browser gave up on UDP. */
const OPEN_WITHIN_MS = 25_000;
/** How long after a failure the next attempt starts; the last one repeats. */
const RETRY_AFTER_MS = [3_000, 10_000, 30_000, 60_000, 180_000];
/** Open for this long, a connection that breaks is tried again at once. */
const STEADY_MS = 60_000;

type Kinds = Record<"host" | "srflx" | "prflx" | "relay", number>;
const noKinds = (): Kinds => ({ host: 0, srflx: 0, prflx: 0, relay: 0 });

/** Counts the kinds of addresses in a candidate, or a description. */
function count(into: Kinds, text: string | undefined) {
  for (const [, kind] of text?.matchAll(/ typ (host|srflx|prflx|relay)\b/g) ?? []) into[kind as keyof Kinds]++;
}

/** The way an open connection goes. */
export interface Route {
  /** "host", "srflx" (through a NAT), "prflx" or "relay", on each side. */
  local?: string;
  remote?: string;
  protocol?: string;
  /** How this side reaches its relay: "udp", "tcp" or "tls". */
  relayProtocol?: string;
  /** Round trip, in ms. */
  rtt?: number;
}

interface StatsRow {
  type: string;
  nominated?: boolean;
  state?: string;
  localCandidateId?: string;
  remoteCandidateId?: string;
  currentRoundTripTime?: number;
  candidateType?: string;
  protocol?: string;
  relayProtocol?: string;
}

/** The way a connection goes, from the browser's statistics. */
export async function routeOf(pc: RTCPeerConnection): Promise<Route | null> {
  const stats = await pc.getStats();
  let route: Route | null = null;
  stats.forEach((r: StatsRow) => {
    if (r.type !== "candidate-pair" || r.state !== "succeeded" || !r.nominated) return;
    const local = r.localCandidateId ? (stats.get(r.localCandidateId) as StatsRow | undefined) : undefined;
    const remote = r.remoteCandidateId ? (stats.get(r.remoteCandidateId) as StatsRow | undefined) : undefined;
    route = {
      local: local?.candidateType,
      remote: remote?.candidateType,
      protocol: local?.protocol,
      relayProtocol: local?.relayProtocol,
      ...(r.currentRoundTripTime !== undefined ? { rtt: Math.round(r.currentRoundTripTime * 1000) } : {}),
    };
  });
  return route;
}

/** Whether these servers have a STUN, or a TURN, address. */
function has(ice: RTCIceServer[], kind: "stun" | "turn"): boolean {
  return ice.some((s) => [s.urls].flat().some((u) => u.startsWith(kind)));
}

class Link {
  readonly pc: RTCPeerConnection;
  readonly channel: RTCDataChannel;
  state: PeerState = "connecting";
  /** Why it failed, and whether it is the other side that says so. */
  why: { why: Why; theirs: boolean } | null = null;
  /** Candidates that came before the other side's description. */
  private early: RTCIceCandidateInit[] = [];
  private readonly timer: ReturnType<typeof setTimeout>;
  private readonly started = performance.now();
  openedAt: number | null = null;
  private relayedThere = false;
  /** For the reason, and the record. */
  private readonly mine = noKinds();
  private readonly theirs = noKinds();
  private readonly errors: { url: string; code: number; text: string }[] = [];
  private readonly steps: string[] = [];
  private publicly: string | null = null;

  constructor(
    readonly id: number,
    readonly attempt: number,
    private readonly offers: boolean,
    private readonly ice: RTCIceServer[],
    private readonly signal: (s: Signal) => void,
    receive: (data: ArrayBuffer) => void,
    private readonly changed: () => void,
    private readonly failed: (link: Link) => void,
  ) {
    let relayOnly = false;
    try {
      // Diagnostics: the TURN relay only (`localStorage["texel.iceRelay"] = "1"`).
      relayOnly = localStorage.getItem("texel.iceRelay") === "1";
    } catch {
      // No storage.
    }
    this.pc = new RTCPeerConnection({ iceServers: ice, iceTransportPolicy: relayOnly ? "relay" : "all" });
    // Both sides make the same channel: nothing to announce.
    this.channel = this.pc.createDataChannel("inputs", { negotiated: true, id: 0, ordered: false, maxRetransmits: 0 });
    this.channel.binaryType = "arraybuffer";
    this.channel.onopen = () => void this.opened();
    this.channel.onclose = () => this.fail(this.openedAt !== null ? "broke" : null);
    this.channel.onmessage = (e: MessageEvent) => {
      if (e.data instanceof ArrayBuffer && e.data.byteLength >= 3) {
        // Who sent it is who this channel goes to, whatever it says.
        new Uint8Array(e.data)[1] = this.id;
        receive(e.data);
      }
    };
    this.pc.onicecandidate = (e) => {
      count(this.mine, e.candidate?.candidate);
      if (e.candidate?.type === "srflx") this.publicly ??= e.candidate.address;
      this.say({ candidate: e.candidate?.toJSON() ?? null });
    };
    this.pc.addEventListener("icecandidateerror", (e) => {
      if (this.errors.length < 12) this.errors.push({ url: e.url, code: e.errorCode, text: e.errorText });
    });
    this.pc.onicegatheringstatechange = () => this.step(`gathering ${this.pc.iceGatheringState}`);
    this.pc.oniceconnectionstatechange = () => this.step(`ice ${this.pc.iceConnectionState}`);
    this.pc.onconnectionstatechange = () => {
      if (this.pc.connectionState === "failed") this.fail(this.openedAt !== null ? "broke" : null);
    };
    this.timer = setTimeout(() => {
      if (this.state === "connecting") this.fail(null);
    }, OPEN_WITHIN_MS);
    if (offers) void this.offer();
  }

  private say(s: Omit<Signal, "type" | "to" | "attempt">) {
    this.signal({ type: "rtc", to: this.id, attempt: this.attempt, ...s });
  }

  private step(what: string) {
    if (this.steps.length < 24) this.steps.push(`${Math.round(performance.now() - this.started)} ${what}`);
  }

  private async offer() {
    try {
      await this.pc.setLocalDescription(await this.pc.createOffer());
      this.say({ description: this.pc.localDescription!.toJSON() });
    } catch (e) {
      console.warn("Netplay's direct connection: no offer", e);
      this.fail("error");
    }
  }

  async handle(s: Signal) {
    if (s.failed) {
      this.step(`they gave up: ${s.failed}`);
      if (this.state !== "failed") this.fail(s.failed, true);
      // Both gave up: what they know tells more than "no way through".
      else if ((this.why?.why === "no-path" || this.why?.why === "no-answer") && THEIRS[s.failed]) {
        this.why = { why: s.failed, theirs: true };
        this.changed();
      }
      return;
    }
    if (this.state === "failed") return;
    if (s.relayed) {
      this.relayedThere = true;
      if (this.state === "direct") {
        this.state = "relayed";
        this.changed();
      }
      return;
    }
    if (s.candidate) {
      count(this.theirs, s.candidate.candidate);
      if (this.pc.remoteDescription) await this.add(s.candidate);
      else this.early.push(s.candidate);
      return;
    }
    if (!s.description) return;
    try {
      count(this.theirs, s.description.sdp);
      await this.pc.setRemoteDescription(s.description);
      this.step(`their ${s.description.type}`);
      for (const c of this.early.splice(0)) await this.add(c);
      if (s.description.type === "offer") {
        await this.pc.setLocalDescription(await this.pc.createAnswer());
        this.say({ description: this.pc.localDescription!.toJSON() });
      }
    } catch (e) {
      // Closed meanwhile: said already.
      if (this.pc.signalingState === "closed") return;
      console.warn("Netplay's direct connection: bad signalling", e);
      this.fail("error");
    }
  }

  /** An address of the other side: one the browser refuses is one less. */
  private async add(c: RTCIceCandidateInit) {
    await this.pc.addIceCandidate(c).catch(() => this.step("a candidate was refused"));
  }

  /** Open: straight to the member, or through the relay? */
  private async opened() {
    clearTimeout(this.timer);
    this.openedAt = performance.now();
    this.step("open");
    const route = await routeOf(this.pc).catch(() => null);
    if (this.channel.readyState !== "open") return;
    this.state = this.relayedThere || route?.local === "relay" || route?.remote === "relay" ? "relayed" : "direct";
    if (route?.local === "relay") this.say({ relayed: true });
    this.record("direct-open", { route });
    this.changed();
  }

  /** What this side can tell of a connection that did not open. */
  private reason(): Why {
    if (!this.pc.remoteDescription) return "no-answer";
    const [stun, turn] = [has(this.ice, "stun"), has(this.ice, "turn")];
    if (turn && !this.mine.relay) {
      // STUN's codes, from TURN: unauthorised, forbidden, a stale login;
      // over the user's quota, out of ports.
      if (this.errors.some((e) => [401, 403, 438, 441].includes(e.code))) return "login";
      if (this.errors.some((e) => [486, 508].includes(e.code))) return "full";
      return stun && this.mine.srflx ? "relay" : "blocked";
    }
    if (stun && !this.mine.srflx && !this.mine.relay) return "blocked";
    return "no-path";
  }

  /** `why`: null, to find out. */
  private fail(why: Why | null, theirs = false) {
    clearTimeout(this.timer);
    if (this.state === "failed") return;
    this.state = "failed";
    this.why = { why: why ?? this.reason(), theirs };
    this.step("failed");
    this.record(this.openedAt !== null ? "direct-lost" : "direct-failed", { why: this.why.why, theirs });
    // The other side may not know: its channel says nothing before it opens.
    if (!theirs) this.say({ failed: this.why.why });
    this.pc.close();
    this.failed(this);
    this.changed();
  }

  private record(kind: string, more: object) {
    record(kind, {
      to: this.id,
      attempt: this.attempt,
      offers: this.offers,
      ms: Math.round(performance.now() - this.started),
      ...more,
      mine: this.mine,
      theirs: this.theirs,
      publicly: this.publicly,
      errors: this.errors,
      steps: this.steps,
    });
  }

  /** Why it failed, in words (null: it did not). */
  get reasonText(): string | null {
    if (!this.why) return null;
    return (this.why.theirs ? THEIRS[this.why.why] : undefined) ?? MINE[this.why.why];
  }

  send(data: Uint8Array<ArrayBuffer>) {
    if (this.channel.readyState !== "open") return;
    try {
      this.channel.send(data);
    } catch {
      // Its buffer is full, or it is closing: lost, as datagrams are.
    }
  }

  close() {
    clearTimeout(this.timer);
    this.channel.onclose = null;
    this.pc.onconnectionstatechange = null;
    this.pc.close();
  }
}

/** A member's connection, as shown. */
export interface PeerStatus {
  state: PeerState;
  /** Why the last attempt failed (also while another is under way). */
  why: string | null;
}

export class Peers {
  private readonly links = new Map<number, Link>();
  /** Members a connection failed to: when it is tried again, and how many
   * times it failed in a row. */
  private readonly retries = new Map<number, { failures: number; why: string | null; timer?: ReturnType<typeof setTimeout> }>();
  private closed = false;

  constructor(
    private readonly me: number,
    private ice: RTCIceServer[],
    private readonly signal: (s: Signal) => void,
    private readonly receive: (data: ArrayBuffer) => void,
    private readonly changed: () => void,
    /** Asks the server for the ICE servers again (`refreshed`): a TURN
     * login lasts some hours. */
    private readonly refresh: () => void,
  ) {
    window.addEventListener("online", this.online);
  }

  /** The ICE servers, with a new login: for the next attempts. */
  refreshed(ice: RTCIceServer[]) {
    this.ice = ice;
  }

  /** A connection to each of these members (the others closed). */
  sync(ids: Iterable<number>) {
    if (this.closed) return;
    const keep = new Set([...ids].filter((id) => id !== this.me));
    for (const id of [...this.links.keys()]) if (!keep.has(id)) this.drop(id);
    for (const id of keep) if (!this.links.has(id)) this.open(id, 1);
    this.changed();
  }

  private drop(id: number) {
    this.links.get(id)?.close();
    this.links.delete(id);
    clearTimeout(this.retries.get(id)?.timer);
    this.retries.delete(id);
  }

  private open(id: number, attempt: number): Link {
    const link = new Link(id, attempt, this.me < id, this.ice, this.signal, this.receive, this.changed, (l) => this.failed(l));
    this.links.set(id, link);
    return link;
  }

  /** The side that offers tries again, later. */
  private failed(link: Link) {
    if (this.closed || this.links.get(link.id) !== link) return;
    this.refresh();
    const steady = link.openedAt !== null && performance.now() - link.openedAt > STEADY_MS;
    const before = this.retries.get(link.id);
    clearTimeout(before?.timer);
    const failures = steady ? 1 : (before?.failures ?? 0) + 1;
    const retry: { failures: number; why: string | null; timer?: ReturnType<typeof setTimeout> } = { failures, why: link.reasonText };
    if (this.me < link.id) {
      const after = RETRY_AFTER_MS[Math.min(failures, RETRY_AFTER_MS.length) - 1]!;
      retry.timer = setTimeout(() => this.again(link.id), after);
    }
    this.retries.set(link.id, retry);
  }

  private again(id: number) {
    const link = this.links.get(id);
    if (this.closed || link?.state !== "failed" || this.me > id) return;
    clearTimeout(this.retries.get(id)?.timer);
    link.close();
    this.open(id, link.attempt + 1);
    this.changed();
  }

  /** The network is back: no waiting. */
  private online = () => {
    for (const id of this.links.keys()) this.again(id);
  };

  /** A signalling message from member `from`. */
  handle(from: number, s: Signal) {
    if (this.closed || from === this.me) return;
    let link = this.links.get(from);
    const offer = s.description?.type === "offer";
    // An offer again: the other side started over.
    if (link && offer && (link.state === "failed" || link.pc.remoteDescription || (s.attempt ?? 1) !== link.attempt)) {
      link.close();
      link = undefined;
    }
    if (!link) {
      // Only the one with the lower id offers.
      if (!offer || from > this.me) return;
      link = this.open(from, s.attempt ?? 1);
    } else if (s.attempt !== undefined && s.attempt !== link.attempt) return;
    void link.handle(s);
  }

  /** A datagram to every open channel, as from this member. */
  send(data: Uint8Array) {
    if (this.closed || !this.links.size) return;
    const copy = new Uint8Array(data);
    copy[1] = this.me;
    for (const link of this.links.values()) link.send(copy);
  }

  /** Each member's connection. */
  status(id: number): PeerStatus | null {
    const link = this.links.get(id);
    if (!link) return null;
    const open = link.state === "direct" || link.state === "relayed";
    return { state: link.state, why: open ? null : (link.reasonText ?? this.retries.get(id)?.why ?? null) };
  }

  /** Each connection and its round trip, for the record. */
  async summary(): Promise<object[]> {
    return Promise.all(
      [...this.links.values()].map(async (l) => ({
        to: l.id,
        state: l.state,
        attempt: l.attempt,
        ...(l.channel.readyState === "open" ? { rtt: (await routeOf(l.pc).catch(() => null))?.rtt } : {}),
      })),
    );
  }

  /** How many are open, of how many. */
  get counts(): { open: number; relayed: number; total: number } {
    let open = 0;
    let relayed = 0;
    for (const l of this.links.values()) {
      if (l.state === "direct" || l.state === "relayed") open++;
      if (l.state === "relayed") relayed++;
    }
    return { open, relayed, total: this.links.size };
  }

  close() {
    this.closed = true;
    window.removeEventListener("online", this.online);
    for (const id of [...this.links.keys()]) this.drop(id);
  }
}
