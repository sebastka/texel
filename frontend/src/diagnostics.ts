// How well games and rooms run, told to the server while its administrator
// has it recorded (see the server's diagnostics.rs): direct connections,
// speed, stalls, the browser, errors, and what the player reports. The
// server gives a key per session: a room's comes with its welcome, a game
// played alone asks for one. Without a key nothing is kept here nor sent.
//
// Never told: chat, passwords, logins, what is on memory cards.

import { h } from "./dom";
import type { NetStatus } from "./protocol";

/** How often events are sent, and speed is summed up. */
const SEND_EVERY_MS = 5_000;
const SUM_EVERY_MS = 15_000;
/** Events kept while the server cannot be reached. */
const MAX_WAITING = 500;
/** Errors and warnings told per session, and how often the same one. */
const MAX_LOGS = 200;
const MAX_SAME = 3;

interface Waiting {
  kind: string;
  at: number;
  data: object;
}

class Recorder {
  private waiting: Waiting[] = [];
  private readonly timer = setInterval(() => void this.flush(), SEND_EVERY_MS);
  private sending = false;
  private logs = 0;
  private readonly same = new Map<string, number>();
  stopped = false;

  /** Resolves once the browser is described. */
  readonly ready: Promise<void>;

  constructor(private readonly key: string) {
    this.ready = describeBrowser().then((b) => this.add("browser", b));
  }

  add(kind: string, data: object) {
    if (this.stopped) return;
    this.waiting.push({ kind, at: performance.now(), data });
    if (this.waiting.length > MAX_WAITING) this.waiting.shift();
  }

  log(level: "error" | "warning", source: string, text: string) {
    const seen = this.same.get(text) ?? 0;
    if (seen >= MAX_SAME || this.logs >= MAX_LOGS) return;
    this.same.set(text, seen + 1);
    this.logs++;
    this.add(level, { source, text: text.slice(0, 1000) });
  }

  /** `last`: the page goes (the request outlives it). */
  async flush(last = false) {
    if (this.sending && !last) return;
    const events = this.waiting.splice(0, 100);
    if (!events.length) return;
    this.sending = true;
    const now = performance.now();
    try {
      const r = await fetch("/api/diagnostics/events", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({
          key: this.key,
          events: events.map((e) => ({ kind: e.kind, ago: Math.round(now - e.at), data: e.data })),
        }),
        keepalive: last,
      });
      // Not recorded any more.
      if (r.status === 410) this.drop();
      // Refused before it reached the server (a proxy), or it is in
      // trouble: later. Else (400, 413) they would never pass.
      else if (r.status === 401 || r.status === 403 || r.status === 429 || r.status >= 500) this.waiting.unshift(...events);
    } catch {
      // The server cannot be reached: later.
      this.waiting.unshift(...events);
    } finally {
      this.sending = false;
    }
    if (last && this.waiting.length && !this.stopped) void this.flush(true);
  }

  private drop() {
    this.stopped = true;
    this.waiting = [];
    clearInterval(this.timer);
    if (room === this) room = null;
    if (game === this) game = null;
    show();
  }

  /** The session is over: what is left goes, tried a few times. */
  async end() {
    clearInterval(this.timer);
    for (let k = 0; k < 6 && !this.stopped; k++) {
      await this.flush();
      if (!this.waiting.length && !this.sending) break;
      await new Promise((r) => setTimeout(r, 5_000));
    }
    this.stopped = true;
  }
}

/** The room's session, and the one of a game played alone. */
let room: Recorder | null = null;
let game: Recorder | null = null;
/** Counts the games started alone: a key asked for a game stopped since. */
let games = 0;

const current = () => room ?? game;
export const recording = () => current() !== null;

/** Records an event, when recorded. */
export function record(kind: string, data: object = {}) {
  current()?.add(kind, data);
}

/** An error or a warning (`source`: where from). */
export function recordLog(level: "error" | "warning", source: string, text: string) {
  current()?.log(level, source, text);
}

/** The room's key (null: not recorded, or out of the room). */
export function recordRoom(key: string | null) {
  void room?.end();
  room = key ? new Recorder(key) : null;
  if (key) listen();
  show();
}

async function startSession(kind: "game" | "test"): Promise<Recorder | null> {
  const r = await fetch("/api/diagnostics", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ kind }),
  }).catch(() => null);
  if (r?.status !== 200) return null;
  return new Recorder(((await r.json()) as { key: string }).key);
}

/** A game starts: in a room, the room's session has it; else its own. */
export function recordGame(about: object) {
  recordGameEnd();
  speed.reset();
  if (room) return record("game-start", about);
  const mine = games;
  void startSession("game").then((r) => {
    if (!r) return;
    r.add("game-start", about);
    // Stopped already.
    if (mine !== games) return void r.end();
    game = r;
    listen();
    show();
  });
}

/** The game stopped. */
export function recordGameEnd() {
  games++;
  if (room) speed.flush();
  else if (game) {
    speed.flush();
    game.add("game-stop", {});
  }
  void game?.end();
  game = null;
  show();
}

/** A connection test's results; whether the server takes them. */
export async function recordTest(ok: boolean, results: object): Promise<boolean> {
  const r = await startSession("test");
  await r?.ready;
  r?.add(ok ? "test" : "test-failed", results);
  await r?.end();
  return r !== null;
}

// --- The game's speed --------------------------------------------------------------------------

/** Sums up what the worker says each second. */
const speed = {
  since: 0,
  fps: [] as number[],
  ms: 0,
  worst: 0,
  size: "",
  stalled: 0,
  stalls: 0,
  stalledAt: 0,
  waitingFor: new Set<string>(),
  net: null as NetStatus | null,
  replayed: 0,

  reset() {
    this.since = performance.now();
    this.fps = [];
    this.ms = this.worst = this.stalled = this.stalls = this.replayed = 0;
    this.waitingFor.clear();
  },

  flush() {
    const now = performance.now();
    if (this.stalledAt) {
      this.stalled += now - this.stalledAt;
      this.stalledAt = now;
    }
    const n = this.fps.length;
    if (n || this.stalled) {
      record("game", {
        seconds: Math.round((now - this.since) / 1000),
        fps: n ? Math.round(this.fps.reduce((a, b) => a + b, 0) / n) : 0,
        fpsLowest: n ? Math.round(Math.min(...this.fps)) : 0,
        frameMs: n ? Number((this.ms / n).toFixed(1)) : 0,
        frameMsWorst: Number(this.worst.toFixed(1)),
        size: this.size,
        ...(this.net
          ? {
              stalls: this.stalls,
              stalledMs: Math.round(this.stalled),
              waitingFor: [...this.waitingFor],
              delay: this.net.delay,
              replayed: this.replayed,
              rtt: Math.round(this.net.members.find((m) => m.me)?.rtt ?? 0),
            }
          : {}),
      });
    }
    this.reset();
  },
};

/** The worker's figures of the last second. */
export function recordStats(s: { fps: number; frameMs: number; frameMsMax: number; width: number; height: number }) {
  if (!recording()) return;
  speed.fps.push(s.fps);
  speed.ms += s.frameMs;
  speed.worst = Math.max(speed.worst, s.frameMsMax);
  speed.size = `${s.width}×${s.height}`;
  if (performance.now() - speed.since >= SUM_EVERY_MS) speed.flush();
}

/** The room's game, as this member runs it: when it waits, and for whom. */
export function recordNet(s: NetStatus) {
  if (!recording()) return;
  const before = speed.net;
  speed.net = s.state === "ended" ? null : s;
  if (s.state !== before?.state || s.epoch !== before?.epoch) {
    // Stalls come and go: summed up.
    if (s.state === "syncing" || s.state === "ended" || (s.state === "playing" && before?.state !== "stalled"))
      record("game-state", { state: s.state, epoch: s.epoch });
  }
  if (s.state === "stalled") {
    if (!speed.stalledAt) {
      speed.stalledAt = performance.now();
      speed.stalls++;
    }
    s.waitingFor.forEach((w) => speed.waitingFor.add(w));
  } else if (speed.stalledAt) {
    speed.stalled += performance.now() - speed.stalledAt;
    speed.stalledAt = 0;
  }
  if (s.rollback) speed.replayed = Math.max(speed.replayed, s.rollback.replayed);
  if (s.note && s.note !== before?.note) record("note", { text: s.note });
}

// --- The browser -------------------------------------------------------------------------------

async function describeBrowser(): Promise<object> {
  const n = navigator as Navigator & {
    deviceMemory?: number;
    connection?: { effectiveType?: string; type?: string; rtt?: number; downlink?: number };
    gpu?: { requestAdapter: () => Promise<{ info?: Record<string, string> } | null> };
  };
  let gpu: string | null = null;
  try {
    const info = (await n.gpu?.requestAdapter())?.info;
    gpu = info ? [info.vendor, info.architecture, info.device, info.description].filter(Boolean).join(" ") || "unnamed" : null;
  } catch {
    // None.
  }
  const c = n.connection;
  return {
    agent: n.userAgent,
    cores: n.hardwareConcurrency,
    memoryGb: n.deviceMemory ?? null,
    screen: `${screen.width}×${screen.height} at ${devicePixelRatio}`,
    webgpu: "gpu" in n,
    gpu,
    webrtc: typeof RTCPeerConnection !== "undefined",
    webtransport: typeof WebTransport !== "undefined",
    isolated: crossOriginIsolated,
    network: c ? { type: c.type ?? null, speed: c.effectiveType ?? null, rtt: c.rtt ?? null, mbps: c.downlink ?? null } : null,
  };
}

const words = (args: unknown[]) =>
  args.map((a) => (a instanceof Error ? `${a.name}: ${a.message}` : typeof a === "string" ? a : String(a))).join(" ");

let listening = false;
/** Errors, warnings and what happens to the page, from the first session. */
function listen() {
  if (listening) return;
  listening = true;
  for (const [name, level] of [
    ["error", "error"],
    ["warn", "warning"],
  ] as const) {
    const said = console[name].bind(console);
    console[name] = (...args: unknown[]) => {
      said(...args);
      recordLog(level, "page", words(args));
    };
  }
  window.addEventListener("error", (e) => recordLog("error", "page", e.message));
  window.addEventListener("unhandledrejection", (e) => recordLog("error", "page", words([e.reason])));
  window.addEventListener("online", () => record("network", { online: true }));
  window.addEventListener("offline", () => record("network", { online: false }));
  document.addEventListener("visibilitychange", () => record("page", { hidden: document.hidden }));
  window.addEventListener("pagehide", () => {
    if (!recording()) return;
    speed.flush();
    record("page", { left: true });
    void room?.flush(true);
    void game?.flush(true);
  });
}

// --- What the player sees ----------------------------------------------------------------------

export const TOLD =
  "The server's administrator has it record how well games run: speed, connections (addresses shortened), your " +
  "browser and its errors. Not the chat, nor any login. Kept 14 days.";

/** In the player's bar, for a game played alone while it is recorded. */
export const reportChip: HTMLElement = h(
  "button.ghost",
  { type: "button", hidden: true, title: TOLD, onclick: () => askReport() },
  "Report a problem",
);

function show() {
  reportChip.hidden = game === null || room !== null;
}

/** Asks the player what went wrong, and sends it with what was recorded. */
export function askReport() {
  const text = h("textarea.report-text", {
    rows: 4,
    maxLength: 1000,
    placeholder: "What went wrong, and when",
    "aria-label": "What went wrong",
  }) as HTMLTextAreaElement;
  const back = document.activeElement as HTMLElement | null;
  const close = () => {
    backdrop.remove();
    back?.focus?.();
  };
  const dialog = h(
    "form.dialog",
    {
      role: "dialog",
      "aria-modal": "true",
      "aria-label": "Report a problem",
      onsubmit: (e: Event) => {
        e.preventDefault();
        const said = text.value.trim();
        if (!said) return text.focus();
        speed.flush();
        record("report", { text: said });
        void current()?.flush();
        dialog.replaceChildren(
          h("h2", {}, "Thank you"),
          h("p", {}, "The server's administrator will see it with what was recorded of this session."),
          h("div.dialog-actions", {}, h("button.primary", { type: "button", onclick: close }, "Close")),
        );
      },
    },
    h("h2", {}, "Report a problem"),
    h("p.muted.small", {}, TOLD),
    text,
    h(
      "div.dialog-actions",
      {},
      h("button.ghost", { type: "button", onclick: close }, "Cancel"),
      h("button.primary", { type: "submit" }, "Send"),
    ),
  );
  const backdrop = h("div.dialog-backdrop", {}, dialog);
  // Not the game's keys.
  backdrop.addEventListener("keydown", (e) => {
    e.stopPropagation();
    if (e.key === "Escape") close();
  });
  document.body.append(backdrop);
  text.focus();
}
