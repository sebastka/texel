// The connection test, in one's settings: each way rooms may connect
// players directly, tried alone from this browser and network, without a
// room or a second player. STUN: does the server tell this network's
// address? A relay (TURN), by each of its addresses: does it accept the
// login, and does it carry data (from this page to itself, through it)?

import { routeOf } from "./peers";

export interface RouteResult {
  /** What was tried, in words, and its address. */
  name: string;
  url: string;
  ok: boolean;
  /** What came out, in words. */
  text: string;
  ms: number | null;
  /** Round trip to the relay. */
  rtt?: number;
  errors: { code: number; text: string }[];
}

const WITHIN_MS = 15_000;

function nameOf(url: string): string {
  if (url.startsWith("stun")) return "Finding this network's address (STUN)";
  if (url.startsWith("turns")) return "Relay, encrypted (TLS)";
  return /transport=tcp/i.test(url) ? "Relay over TCP" : "Relay over UDP";
}

/** Each address of the servers alone, with its login. */
function routes(ice: RTCIceServer[]): { url: string; server: RTCIceServer }[] {
  return ice.flatMap((s) =>
    [s.urls].flat().map((url) => ({ url, server: { urls: url, username: s.username, credential: s.credential } as RTCIceServer })),
  );
}

/** Tries every way at once; `done` hears each as it ends. */
export async function testConnections(ice: RTCIceServer[], done: (index: number, r: RouteResult) => void): Promise<RouteResult[]> {
  return Promise.all(
    routes(ice).map(async ({ url, server }, i) => {
      const r = await (url.startsWith("stun") ? stun(url, server) : relay(url, server)).catch(
        (e: unknown): RouteResult => ({ name: nameOf(url), url, ok: false, text: `the browser refused: ${String(e)}`, ms: null, errors: [] }),
      );
      done(i, r);
      return r;
    }),
  );
}

export const routeNames = (ice: RTCIceServer[]) => routes(ice).map((r) => nameOf(r.url));

function listenErrors(pc: RTCPeerConnection, errors: RouteResult["errors"]) {
  pc.addEventListener("icecandidateerror", (e) => {
    if (errors.length < 8) errors.push({ code: e.errorCode, text: e.errorText });
  });
}

async function stun(url: string, server: RTCIceServer): Promise<RouteResult> {
  const pc = new RTCPeerConnection({ iceServers: [server] });
  const errors: RouteResult["errors"] = [];
  listenErrors(pc, errors);
  const started = performance.now();
  try {
    pc.createDataChannel("test");
    const ms = await new Promise<number | null>((resolve) => {
      const timer = setTimeout(() => resolve(null), WITHIN_MS);
      pc.onicecandidate = (e) => {
        if (e.candidate?.type === "srflx") resolve(performance.now() - started);
        // No more: a computer without a NAT is told nothing new, and
        // browsers leave the answer out. No error then, where they say.
        else if (!e.candidate?.candidate) {
          clearTimeout(timer);
          resolve(null);
        }
      };
      void pc.createOffer().then((o) => pc.setLocalDescription(o));
    });
    const ok = ms !== null;
    return {
      name: nameOf(url),
      url,
      ok,
      text: ok ? "answers" : "no answer: this network or a VPN blocks it, or the server is down",
      ms: ok ? Math.round(ms) : null,
      errors,
    };
  } finally {
    pc.close();
  }
}

/** Two ends in this page, each allowed the relay only. */
async function relay(url: string, server: RTCIceServer): Promise<RouteResult> {
  const config: RTCConfiguration = { iceServers: [server], iceTransportPolicy: "relay" };
  const [a, b] = [new RTCPeerConnection(config), new RTCPeerConnection(config)];
  const errors: RouteResult["errors"] = [];
  listenErrors(a, errors);
  const started = performance.now();
  let accepted: number | null = null;
  try {
    const channel = a.createDataChannel("test", { negotiated: true, id: 0 });
    const other = b.createDataChannel("test", { negotiated: true, id: 0 });
    const early: Record<"a" | "b", RTCIceCandidate[]> = { a: [], b: [] };
    let described = false;
    const opened = new Promise<boolean>((resolve) => {
      const timer = setTimeout(() => resolve(false), WITHIN_MS);
      const end = (ok: boolean) => {
        clearTimeout(timer);
        resolve(ok);
      };
      channel.onopen = () => end(true);
      const pass = (to: RTCPeerConnection, c: RTCIceCandidate) => void to.addIceCandidate(c).catch(() => undefined);
      a.onicecandidate = (e) => {
        if (e.candidate?.candidate) {
          accepted ??= performance.now() - started;
          if (described) pass(b, e.candidate);
          else early.a.push(e.candidate);
        }
      };
      a.addEventListener("icegatheringstatechange", () => {
        if (a.iceGatheringState === "complete" && accepted === null) end(false);
      });
      b.onicecandidate = (e) => {
        if (!e.candidate?.candidate) return;
        if (described) pass(a, e.candidate);
        else early.b.push(e.candidate);
      };
      a.onconnectionstatechange = () => {
        if (a.connectionState === "failed") end(false);
      };
      void (async () => {
        await a.setLocalDescription(await a.createOffer());
        await b.setRemoteDescription(a.localDescription!);
        await b.setLocalDescription(await b.createAnswer());
        await a.setRemoteDescription(b.localDescription!);
        described = true;
        for (const c of early.a) pass(b, c);
        for (const c of early.b) pass(a, c);
      })().catch(() => end(false));
    });
    const ok = await opened;
    const base = { name: nameOf(url), url, errors };
    if (!ok) {
      const refused = errors.some((e) => [401, 403, 438, 441].includes(e.code));
      const full = errors.some((e) => [486, 508].includes(e.code));
      return {
        ...base,
        ok: false,
        text:
          accepted !== null
            ? "accepts the login, but carries no data"
            : refused
              ? "refuses the login: the server's secret for it is wrong"
              : full
                ? "gives no more connections for now"
                : "no way through: this network or a VPN blocks it, or the relay is down or refuses the login",
        ms: accepted === null ? null : Math.round(accepted),
      };
    }
    // A round trip through the relay, both ways: the best of five.
    other.onmessage = (e) => other.send(e.data as string);
    let rtt = Infinity;
    for (let k = 0; k < 5; k++) {
      const at = performance.now();
      const back = await new Promise<boolean>((resolve) => {
        const timer = setTimeout(() => resolve(false), 3000);
        channel.onmessage = () => {
          clearTimeout(timer);
          resolve(true);
        };
        channel.send("ping");
      });
      if (back) rtt = Math.min(rtt, performance.now() - at);
    }
    // The ping went to the relay and back, and so did its answer.
    rtt /= 2;
    const carried = Number.isFinite(rtt);
    // Really through the relay (the browser was told nothing else).
    const route = await routeOf(a).catch(() => null);
    return {
      ...base,
      ok: carried,
      text: carried
        ? `carries data, ${Math.round(rtt)} ms to it and back${route?.relayProtocol ? ` (${route.relayProtocol})` : ""}`
        : "opened, but carries no data",
      ms: Math.round(accepted ?? performance.now() - started),
      ...(carried ? { rtt: Math.round(rtt) } : {}),
    };
  } finally {
    a.close();
    b.close();
  }
}

/** What it all means for rooms. */
export function verdict(results: RouteResult[]): string {
  const stunOk = results.some((r) => r.url.startsWith("stun") && r.ok);
  const relays = results.filter((r) => r.url.startsWith("turn"));
  const relayOk = relays.some((r) => r.ok);
  if (relayOk) {
    return stunOk
      ? "Direct connections should work from this network: straight to the other player where both networks allow it, else through the relay."
      : "Direct connections should work from this network, through the relay.";
  }
  if (stunOk) {
    return relays.length
      ? "Only straight connections can work from this network: with some other players' networks, inputs will go through the server."
      : "Straight connections may work from this network. The server has no relay for when they do not.";
  }
  return (
    "Nothing answers: direct connections cannot work from here, and inputs will go through the server. " +
    "If a VPN is on, turn it off, or let this site go around it, and test again. Another browser may do too."
  );
}
