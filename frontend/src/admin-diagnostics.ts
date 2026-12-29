// The administration's Diagnostics tab: the rooms, games and connection
// tests recorded (the server's diagnostics.rs), each opening on its players
// side by side, what happened in order, and its file to download.

import { api, type DiagDetail, type DiagEvent, type DiagSession } from "./api";
import { h } from "./dom";
import { shownTitle } from "./meta";

const KIND = { room: "Room", game: "Game", test: "Connection test" } as const;
/** Events that say something went wrong (as the server counts them). */
const PROBLEMS = new Set(["error", "report", "direct-failed", "direct-lost", "datagrams-failed", "desync", "room-lost", "test-failed", "disc-wait"]);
/** Told in the players' columns: left out of the list. */
const IN_COLUMNS = new Set(["game", "connection", "browser"]);
/** Fields left to the file: too long to read here. */
const IN_FILE = new Set(["mine", "theirs", "steps", "offers", "to", "bios"]);

const NAMES: Record<string, string> = {
  joined: "Joined",
  left: "Left",
  host: "Became the host",
  report: "Reported",
  error: "Error",
  warning: "Warning",
  note: "The game said",
  settings: "Room settings",
  test: "Connection test",
  "test-failed": "Connection test",
  pause: "Pause",
  page: "Page",
  network: "Network",
  renderer: "Drawing changed",
  resolution: "Resolution",
  desync: "Drifted apart",
  behind: "Far behind: asked for the state",
  "room-lost": "Lost the room",
  "game-changed": "Room's game changed",
  "game-start": "Game chosen",
  "game-running": "Game running",
  "game-stop": "Game stopped",
  "disc-wait": "Waiting for the disc",
  "disc-back": "The disc is back",
  "game-state": "Game in the room",
  "direct-open": "Direct connection open",
  "direct-failed": "Direct connection failed",
  "direct-lost": "Direct connection broke",
  "datagrams-open": "Datagrams open",
  "datagrams-failed": "Datagrams failed",
};

const num = (v: unknown) => (typeof v === "number" ? v : null);
const text = (v: unknown) => (v === null || v === undefined ? "" : typeof v === "object" ? JSON.stringify(v) : String(v));
const lasted = (ms: number) => (ms < 60_000 ? `${Math.round(ms / 1000)} s` : `${Math.round(ms / 60_000)} min`);

/** An event's data, in one line. */
function details(e: DiagEvent): string {
  const d = e.data;
  if (!d) return "";
  if (typeof d.text === "string") return d.source ? `${d.text} (${text(d.source)})` : d.text;
  if (Array.isArray(d.routes)) {
    const routes = d.routes as { name: string; url: string; ok: boolean; text: string; errors: { code: number; text: string }[] }[];
    return routes
      .map((r) => `${r.name} (${r.url}): ${r.ok ? "" : "fails, "}${r.text}${r.ok || !r.errors.length ? "" : ` [${r.errors.map((x) => `${x.code} ${x.text}`).join(", ")}]`}`)
      .join(" · ");
  }
  return Object.entries(d)
    .filter(([k, v]) => !IN_FILE.has(k) && v !== null && !(Array.isArray(v) && !v.length))
    .map(([k, v]) => `${k}: ${text(v)}`)
    .join(" · ");
}

/** A player's column: who, on what, how it ran, how they were connected. */
function side(d: DiagDetail, s: DiagDetail["sides"][number]): HTMLElement {
  const mine = d.events.filter((e) => e.member === s.member);
  const last = (kind: string) => mine.findLast((e) => e.kind === kind)?.data ?? null;
  const nameOf = (id: unknown) => d.sides.find((x) => x.member === id)?.name ?? `player ${text(id)}`;
  const browser = last("browser");
  const games = mine.filter((e) => e.kind === "game").map((e) => e.data ?? {});
  const running = last("game-running");
  const rows: [string, string][] = [
    ["From", [s.address, s.account ? null : "no account"].filter(Boolean).join(", ") || "—"],
    ["Browser", text(browser?.agent) || "—"],
    [
      "Computer",
      browser
        ? [`${text(browser.cores)} cores`, browser.memoryGb ? `${text(browser.memoryGb)} GB or more` : null, text(browser.gpu) || "no WebGPU card"]
            .filter(Boolean)
            .join(", ")
        : "—",
    ],
  ];
  if (running) rows.push(["Drawing", `${text(running.renderer) || (running.webgpu ? "WebGPU" : "software")}, ${text(running.scale)}×`]);
  if (games.length) {
    const seconds = games.reduce((n, g) => n + (num(g.seconds) ?? 0), 0);
    const fps = games.reduce((n, g) => n + (num(g.fps) ?? 0) * (num(g.seconds) ?? 0), 0) / Math.max(1, seconds);
    const stalled = games.reduce((n, g) => n + (num(g.stalledMs) ?? 0), 0);
    const worst = games.map((g) => num(g.frameMsWorst)).filter((x) => x !== null);
    const waited = new Set(games.flatMap((g) => (Array.isArray(g.waitingFor) ? (g.waitingFor as string[]) : [])));
    rows.push([
      "Speed",
      `${Math.round(fps)} fps on average, ${Math.min(...games.map((g) => num(g.fpsLowest) ?? 0))} at the lowest` +
        // (The desktop application does not say.)
        (worst.length ? `; slowest frame ${Math.max(...worst)} ms` : ""),
    ]);
    if (d.kind === "room") {
      rows.push(["Waits", stalled ? `${lasted(stalled)} in all, for ${[...waited].join(", ") || "?"}` : "none"]);
    }
  }
  const connections = mine.filter((e) => e.kind === "connection").map((e) => e.data ?? {});
  if (connections.length) {
    const rtts = connections.map((c) => num(c.rtt)).filter((x) => x !== null);
    if (rtts.length) rows.push(["To the server", `${Math.min(...rtts)} to ${Math.max(...rtts)} ms there and back`]);
    const first = { server: 0, datagram: 0, direct: 0 };
    for (const c of connections) {
      const f = c.inputsFirstBy as Partial<typeof first> | undefined;
      for (const k of ["server", "datagram", "direct"] as const) first[k] += f?.[k] ?? 0;
    }
    const all = first.server + first.datagram + first.direct;
    if (all) {
      const share = (n: number) => `${Math.round((100 * n) / all)}%`;
      rows.push(["Inputs came first", `directly ${share(first.direct)}, as datagrams ${share(first.datagram)}, by the server ${share(first.server)}`]);
    }
    rows.push(["Datagrams", text(connections.at(-1)?.datagrams)]);
  }
  // Each other player's connection: its last word, and its attempts.
  for (const other of d.sides.filter((o) => o.member !== s.member)) {
    const tries = mine.filter((e) => e.kind.startsWith("direct-") && e.data?.to === other.member);
    const end = tries.at(-1);
    if (!end?.data) continue;
    const route = end.data.route as { local?: string; remote?: string; relayProtocol?: string; rtt?: number } | null | undefined;
    // Whether the way is relayed, the side that uses the relay knows.
    const theirs = d.events.findLast((e) => e.member === other.member && e.kind === "direct-open" && e.data?.to === s.member);
    const via = [route, theirs?.data?.route as typeof route].find((r) => r?.local === "relay");
    const said =
      end.kind === "direct-open"
        ? `open in ${((num(end.data.ms) ?? 0) / 1000).toFixed(1)} s, ` +
          (via || route?.remote === "relay" ? `through the relay${via?.relayProtocol ? ` (${via.relayProtocol})` : ""}` : "straight") +
          (route?.rtt !== undefined ? `, ${route.rtt} ms` : "")
        : `${end.kind === "direct-lost" ? "broke" : "failed"}: ${text(end.data.why)}${end.data.theirs ? " (on their side)" : ""}`;
    const count = (kind: string) => tries.slice(0, -1).filter((e) => e.kind === kind).length;
    const before = [
      ["failed", count("direct-failed")],
      ["broke", count("direct-lost")],
    ].flatMap(([what, n]) => (n ? [`${what} ${n === 1 ? "once" : `${n} times`}`] : []));
    rows.push([`Direct to ${nameOf(other.member)}`, `${said}${before.length ? `; before: ${before.join(", ")}` : ""}`]);
  }
  return h("div.diag-side", {}, h("h4", {}, s.name), h("dl", {}, ...rows.flatMap(([k, v]) => [h("dt", {}, k), h("dd", {}, v)])));
}

function detail(d: DiagDetail): HTMLElement {
  const names = new Map(d.sides.map((s) => [s.member, s.name]));
  const time = (at: number) => new Date(at).toLocaleTimeString();
  const save = h(
    "button.ghost.small-button",
    {
      onclick: () => {
        const url = URL.createObjectURL(new Blob([JSON.stringify(d, null, 1)], { type: "application/json" }));
        const stamp = new Date(d.started).toISOString().slice(0, 16).replaceAll(":", "");
        h("a", { href: url, download: `texel-diagnostics-${stamp}-${d.id}.json` }).click();
        setTimeout(() => URL.revokeObjectURL(url), 10_000);
      },
    },
    "Download",
  );
  const shown = d.events.filter((e) => !IN_COLUMNS.has(e.kind));
  return h(
    "div.diag-detail",
    {},
    h("div.diag-sides", {}, ...d.sides.map((s) => side(d, s))),
    h(
      "ol.diag-events",
      {},
      ...shown.map((e) =>
        h(
          `li${PROBLEMS.has(e.kind) ? ".problem" : ""}`,
          {},
          h("span.muted.small.nowrap", {}, time(e.at)),
          h("span.small", {}, e.member === null ? "Server" : (names.get(e.member) ?? "?")),
          h("span", {}, h("strong", {}, NAMES[e.kind] ?? e.kind), " ", h("span.small.diag-data", {}, details(e))),
        ),
      ),
    ),
    h("div.card-actions", {}, save, h("span.muted.small", {}, `The file has everything (${d.events.length} entries). In the log: session ${d.id}.`)),
  );
}

export function diagnosticsSection(table: (heads: string[], body: HTMLElement) => HTMLElement, fail: (e: unknown) => void) {
  const body = h("tbody");
  const off = h("p.notice-line", { hidden: true }, "Nothing is recorded now: turn it on in the ", h("a", { href: "#/admin/settings" }, "Settings tab"), ".");
  const more = h("button.ghost.small-button", { hidden: true }, "Older…") as HTMLButtonElement;
  let oldest: number | undefined;

  const row = (s: DiagSession): HTMLElement[] => {
    const place = h("td", { colSpan: 5 });
    const under = h("tr.diag-open", { hidden: true }, place);
    const what = `${KIND[s.kind]}${s.room ? ` ${s.room}` : ""}`;
    const open = h("button.link-button", { type: "button", "aria-expanded": "false" }, what) as HTMLButtonElement;
    open.onclick = () => {
      under.hidden = !under.hidden;
      open.setAttribute("aria-expanded", String(!under.hidden));
      if (!under.hidden) void api.diagnosticsOf(s.id).then((d) => place.replaceChildren(detail(d)), fail);
    };
    return [
      h(
        "tr",
        {},
        h("td.nowrap", { "data-label": "When" }, new Date(s.started).toLocaleString(), s.ended ? h("span.muted.small", {}, ` · ${lasted(s.ended - s.started)}`) : null),
        h("td", { "data-label": "What" }, open),
        h("td", { "data-label": "Game" }, s.subject ? shownTitle(s.subject) : "—"),
        h("td", { "data-label": "Players" }, s.players.join(", ") || "—"),
        h(
          "td",
          { "data-label": "Problems" },
          s.problems ? h("span.diag-problems", {}, String(s.problems)) : "none",
          s.reports ? h("span.small", {}, s.reports === 1 ? " · a report" : ` · ${s.reports} reports`) : null,
        ),
      ),
      under,
    ];
  };

  async function page(reset: boolean) {
    try {
      const list = await api.diagnostics(reset ? undefined : oldest);
      if (reset) body.replaceChildren();
      body.append(...list.flatMap(row));
      if (!body.childElementCount) body.append(h("tr", {}, h("td.muted", { colSpan: 5 }, "Nothing yet.")));
      oldest = list.at(-1)?.started;
      more.hidden = list.length < 50;
    } catch (e) {
      fail(e);
    }
  }
  more.onclick = () => void page(false);
  return {
    element: h("div.diagnostics", {}, off, table(["When", "What", "Game", "Players", "Problems"], body), more),
    load: () => page(true),
    recording: (on: boolean) => (off.hidden = on),
  };
}
