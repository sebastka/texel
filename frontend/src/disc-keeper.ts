// The worker downloading a whole disc to this computer while its game runs
// (see disc-store.ts): apart from the emulation worker, whose time the
// writing would take.

import { BLOCK, discFolder, layout, SEGMENT, segmentBlocks, wholeSegment } from "./disc-store";
import type { DiscFile } from "./protocol";

export type ToKeeper =
  | { type: "start"; gameId: string; files: DiscFile[] }
  /** The game is reading: it goes first. */
  | { type: "hold"; on: boolean };

export type FromKeeper =
  | { type: "segment"; n: number }
  /** Bytes kept so far. */
  | { type: "progress"; done: number }
  /** The download ended there. */
  | { type: "error"; message: string; full: boolean };

/** Requests under way at once. */
const AT_ONCE = 2;
/** Blocks a request asks for at most (the server's `MAX_BLOCKS`). */
const MOST = 16;
/** A request should take about this long: longer, and the game's own reads
 * wait behind it on the line. */
const TARGET_MS = 400;
/** Failures in a row before giving up. */
const TRIES = 8;

const scope = self as unknown as DedicatedWorkerGlobalScope;
const post = (m: FromKeeper) => scope.postMessage(m);
const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

let held = false;
/** Blocks asked for at once, by how long the last ones took. */
let several = 2;

scope.onmessage = (e: MessageEvent<ToKeeper>) => {
  const m = e.data;
  if (m.type === "hold") held = m.on;
  else keep(m.gameId, m.files).catch((err: unknown) => post({ type: "error", message: why(err), full: err instanceof NoSpace || isQuota(err) }));
};

/** The browser allows less than the disc needs. */
class NoSpace extends Error {}

/** The browser refused a write for lack of space. */
function isQuota(e: unknown): boolean {
  return e instanceof DOMException && e.name === "QuotaExceededError";
}

function why(e: unknown): string {
  if (isQuota(e)) return "no space left for it in this browser";
  return e instanceof Error ? e.message : String(e);
}

async function keep(gameId: string, files: DiscFile[]) {
  const { first, blocks } = layout(files);
  const folder = await discFolder(gameId, files, true);
  if (!folder) return;
  const segments = Math.ceil(blocks / SEGMENT);
  const todo: number[] = [];
  let done = 0;
  for (let n = 0; n < segments; n++) {
    if (await wholeSegment(folder, n, blocks)) done += segmentBlocks(n, blocks);
    else todo.push(n);
  }
  let told = 0;
  const progress = (now = false) => {
    if (!now && performance.now() - told < 500) return;
    told = performance.now();
    post({ type: "progress", done: done * BLOCK });
  };
  progress(true);
  const { quota = Infinity, usage = 0 } = await navigator.storage.estimate();
  const missing = (blocks - done) * BLOCK;
  if (missing > quota - usage) {
    const gb = (n: number) => `${(n / 1e9).toFixed(1)} GB`;
    throw new NoSpace(`it needs ${gb(missing)}, and this browser allows ${gb(Math.max(0, quota - usage))} more`);
  }
  for (const n of todo) {
    let access: FileSystemSyncAccessHandle;
    for (;;) {
      try {
        access = await (await folder.getFileHandle(String(n), { create: true })).createSyncAccessHandle();
        break;
      } catch (e) {
        if (!(e instanceof DOMException && e.name === "NoModificationAllowedError")) throw e;
        // Another tab is at it: it may finish, or be closed.
        await sleep(3000);
      }
    }
    const from = n * SEGMENT;
    const count = segmentBlocks(n, blocks);
    // Meanwhile finished by that tab.
    if (access.getSize() === count * BLOCK + 1) {
      access.close();
      done += count;
    } else {
      try {
        access.truncate(0);
        let next = from;
        const line = async () => {
          while (next < from + count) {
            const at = next;
            // Not past the segment, nor its file.
            let file = 0;
            while (file + 1 < first.length && first[file + 1]! <= at) file++;
            const end = Math.min(from + count, first[file + 1] ?? blocks);
            const n = Math.min(several, end - at);
            next += n;
            const data = await get(gameId, files, file, at - first[file]!, n);
            access.write(data, { at: (at - from) * BLOCK });
            done += n;
            progress();
          }
        };
        await Promise.all(Array.from({ length: AT_ONCE }, line));
        // Whole only once the rest is on the disk (see `wholeSegment`).
        access.truncate(count * BLOCK);
        access.flush();
        access.write(new Uint8Array(1), { at: count * BLOCK });
        access.flush();
      } finally {
        access.close();
      }
    }
    post({ type: "segment", n });
  }
  progress(true);
}

async function get(gameId: string, files: DiscFile[], file: number, block: number, n: number): Promise<Uint8Array<ArrayBuffer>> {
  const f = files[file]!;
  const url = `/api/games/${encodeURIComponent(gameId)}/files/${file}/blocks/${block}?n=${n}&v=${encodeURIComponent(f.version ?? "")}`;
  for (let tries = 1; ; tries++) {
    while (held) await sleep(20);
    const start = performance.now();
    try {
      // Not in the browser's cache as well.
      const resp = await fetch(url, { cache: "no-store", priority: "low" });
      if (resp.ok) {
        const data = new Uint8Array(await resp.arrayBuffer());
        if (data.length !== Math.min(n * BLOCK, f.size - block * BLOCK)) throw new Error("the disc came cut short");
        const ms = performance.now() - start;
        if (ms < TARGET_MS / 2 && n === several) several = Math.min(MOST, several * 2);
        else if (ms > TARGET_MS * 1.5) several = Math.max(1, several >> 1);
        return data;
      }
      if (resp.status === 409) tries = TRIES;
      throw new Error(resp.status === 409 ? "the disc changed on the server: start the game again" : `the server answered HTTP ${resp.status}`);
    } catch (e) {
      if (tries >= TRIES) throw e;
      await sleep(Math.min(30_000, 500 * 2 ** tries));
    }
  }
}
