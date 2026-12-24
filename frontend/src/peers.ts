// Netplay's direct connections: a WebRTC data channel to each other member
// of the room, unordered and never sent again, that carries the running
// game's datagrams (inputs) straight to them, besides the server's copies
// (the WebSocket's, and its datagrams'): whichever comes first counts (see
// netplay.ts). The member with the lower id makes the offer; offers,
// answers and candidates go over the room's WebSocket ("rtc" messages,
// routed by the server to one member). The ICE servers are the server's
// (STUN, and TURN with logins of a few hours, see its ice.rs).

/** A direct connection to a member: being set up, open straight to it or
 * through a TURN relay, or failed (the server's copies carry everything). */
export type PeerState = "connecting" | "direct" | "relayed" | "failed";

/** A signalling message, as sent to one member. */
interface Signal {
  type: "rtc";
  to: number;
  description?: RTCSessionDescriptionInit;
  candidate?: RTCIceCandidateInit | null;
}

/** How long a connection may take to open before it counts as failed. */
const OPEN_WITHIN_MS = 15_000;

class Link {
  readonly pc: RTCPeerConnection;
  readonly channel: RTCDataChannel;
  state: PeerState = "connecting";
  /** Candidates that came before the other side's description. */
  private early: RTCIceCandidateInit[] = [];
  private readonly timer: ReturnType<typeof setTimeout>;

  constructor(
    readonly id: number,
    offers: boolean,
    ice: RTCIceServer[],
    private readonly signal: (s: Signal) => void,
    receive: (data: ArrayBuffer) => void,
    private readonly changed: () => void,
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
    this.channel.onclose = () => this.fail();
    this.channel.onmessage = (e: MessageEvent) => {
      if (e.data instanceof ArrayBuffer && e.data.byteLength >= 3) {
        // Who sent it is who this channel goes to, whatever it says.
        new Uint8Array(e.data)[1] = this.id;
        receive(e.data);
      }
    };
    this.pc.onicecandidate = (e) => this.signal({ type: "rtc", to: this.id, candidate: e.candidate?.toJSON() ?? null });
    this.pc.onconnectionstatechange = () => {
      if (this.pc.connectionState === "failed") this.fail();
    };
    this.timer = setTimeout(() => {
      if (this.state === "connecting") this.fail();
    }, OPEN_WITHIN_MS);
    if (offers) void this.offer();
  }

  private async offer() {
    try {
      await this.pc.setLocalDescription(await this.pc.createOffer());
      this.signal({ type: "rtc", to: this.id, description: this.pc.localDescription!.toJSON() });
    } catch (e) {
      console.warn("Netplay's direct connection: no offer", e);
      this.fail();
    }
  }

  async handle(s: Signal) {
    try {
      if (s.description) {
        await this.pc.setRemoteDescription(s.description);
        for (const c of this.early.splice(0)) await this.pc.addIceCandidate(c);
        if (s.description.type === "offer") {
          await this.pc.setLocalDescription(await this.pc.createAnswer());
          this.signal({ type: "rtc", to: this.id, description: this.pc.localDescription!.toJSON() });
        }
      } else if (s.candidate) {
        if (this.pc.remoteDescription) await this.pc.addIceCandidate(s.candidate);
        else this.early.push(s.candidate);
      }
    } catch (e) {
      console.warn("Netplay's direct connection: bad signalling", e);
      this.fail();
    }
  }

  /** Open: straight to the member, or through the relay? */
  private async opened() {
    clearTimeout(this.timer);
    let relayed = false;
    try {
      const stats = await this.pc.getStats();
      stats.forEach((r: { type: string; nominated?: boolean; state?: string; localCandidateId?: string; remoteCandidateId?: string }) => {
        if (r.type !== "candidate-pair" || r.state !== "succeeded" || !r.nominated) return;
        for (const id of [r.localCandidateId, r.remoteCandidateId]) {
          if (id && (stats.get(id) as { candidateType?: string } | undefined)?.candidateType === "relay") relayed = true;
        }
      });
    } catch {
      // Unknown: called direct.
    }
    if (this.channel.readyState !== "open") return;
    this.state = relayed ? "relayed" : "direct";
    this.changed();
  }

  private fail() {
    clearTimeout(this.timer);
    if (this.state === "failed") return;
    this.state = "failed";
    this.pc.close();
    this.changed();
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

export class Peers {
  private readonly links = new Map<number, Link>();
  private closed = false;

  constructor(
    private readonly me: number,
    private readonly ice: RTCIceServer[],
    private readonly signal: (s: Signal) => void,
    private readonly receive: (data: ArrayBuffer) => void,
    private readonly changed: () => void,
  ) {}

  /** A connection to each of these members (the others closed). */
  sync(ids: Iterable<number>) {
    if (this.closed) return;
    const keep = new Set([...ids].filter((id) => id !== this.me));
    for (const [id, link] of this.links) {
      if (!keep.has(id)) {
        link.close();
        this.links.delete(id);
      }
    }
    for (const id of keep) if (!this.links.has(id)) this.open(id);
    this.changed();
  }

  private open(id: number): Link {
    const link = new Link(id, this.me < id, this.ice, this.signal, this.receive, this.changed);
    this.links.set(id, link);
    return link;
  }

  /** A signalling message from member `from`. */
  handle(from: number, s: Signal) {
    if (this.closed || from === this.me) return;
    let link = this.links.get(from);
    // An offer again: the other side started over.
    if (link && s.description?.type === "offer" && (link.state === "failed" || link.pc.remoteDescription)) {
      link.close();
      link = undefined;
    }
    if (!link) {
      // Only the one with the lower id offers.
      if (s.description?.type !== "offer" || from > this.me) return;
      link = this.open(from);
    }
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
  state(id: number): PeerState | null {
    return this.links.get(id)?.state ?? null;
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
    for (const link of this.links.values()) link.close();
    this.links.clear();
  }
}
