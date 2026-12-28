// Reads a game's disc on the server, for the core, which reads sectors in
// the middle of an instruction: a block that is not there yet stops the
// game as long as the server takes to answer. So blocks are had ahead of
// time: those that came next in earlier plays, by anyone (the server
// learns them: `reads.rs`), else those after; or the whole disc, for
// players who asked to keep it (disc-store.ts). The browser's cache keeps
// what was read, for later plays too.

import type { FromKeeper, ToKeeper } from "./disc-keeper";
import { BLOCK, discFolder, layout, removeDiscs, SEGMENT, wholeSegment } from "./disc-store";
import type { DiscFile } from "./protocol";

/** What is kept of the disc on this computer, for the page: `on`, asked
 * for; in bytes. */
export interface DiscKept {
  on: boolean;
  done: number;
  total: number;
  /** The download ended, and why; `full`: the browser allows no more space. */
  error?: string;
  full?: boolean;
}

/** A block: its file's index, and its number in it (as `reads.rs` has it). */
type Block = number;
const FILE_SHIFT = 20;
/** What the first block read comes after. */
export const START: Block = 0xffff_ffff;
/** Blocks had ahead by what came next before, at most, and how likely
 * (from here) each must be. More made slow lines slower. */
const LEARNT_AHEAD = 12;
const LIKELY = 0.1;
/** Blocks read on in order: at most, and where the next ones are known. */
const READ_AHEAD = 6;
const READ_AHEAD_KNOWN = 2;
/** Requests under way at once: browsers allow 6 to a server over HTTP/1.1,
 * and the game's own must not wait for one. */
const AT_ONCE = 4;
/** Blocks had ahead and not asked for are dropped past this many (the
 * browser's cache still has them). */
const AHEAD_KEPT = 24;
/** While the server does not answer: how long before a block is asked for
 * again, the last one from then on. */
const AGAIN_MS = [500, 1000, 2000, 4000, 8000];
/** How often the server is told what was read, and with how many pairs. */
const TELL_MS = 20_000;
const TELL_PAIRS = 2000;

const canSleep = typeof SharedArrayBuffer !== "undefined";

/** What is at `url`, or the HTTP status (0: no answer, or one the page's
 * policy keeps from it, as a redirection to another site). */
function readOnce(url: string): Uint8Array | number {
  const xhr = new XMLHttpRequest();
  try {
    xhr.open("GET", url, false);
    xhr.responseType = "arraybuffer";
    xhr.send();
  } catch {
    return 0;
  }
  return xhr.status === 200 ? new Uint8Array(xhr.response as ArrayBuffer) : xhr.status;
}

export class ServerDisc {
  /** Blocks that came after one, and how likely; what of. */
  private next = new Map<Block, [Block, number][]>();
  private version = "";
  /** Pairs to tell the server; null when it does not want them. */
  private pairs: number[] | null = [];
  private readonly timer = setInterval(() => void this.tell(), TELL_MS);
  /** The last block read; null when what comes next follows from nothing
   * (a state loaded). */
  private last: Block | null = START;
  private inARow = 0;
  /** Blocks had ahead, asked for, to ask for; and all asked for so far. */
  private readonly ahead = new Map<Block, Uint8Array>();
  private underWay = 0;
  private queue: Block[] = [];
  private readonly asked = new Set<Block>();
  /** The disc kept here: its segments there, once whole. */
  private segments: (File | null)[] | null = null;
  private readonly first: number[];
  private readonly blocks: number;
  private reader: FileReaderSync | null = null;
  private keeper: Worker | null = null;
  private held = false;
  private closed = false;
  /** Time spent waiting for a server that did not answer, or refused: not
   * the emulation's (the worker takes it, and sets it back). */
  waitedMs = 0;

  constructor(
    private readonly gameId: string,
    private readonly files: DiscFile[],
    private readonly onKept: (kept: DiscKept) => void,
    /** The game waits for the server (true), or goes on. */
    private readonly onWait: (waiting: boolean) => void,
  ) {
    ({ first: this.first, blocks: this.blocks } = layout(files));
  }

  /** To await before the game runs: what is known and kept of the disc. */
  async open() {
    await Promise.all([this.learn(), this.openKept()]);
    if (this.last === START) this.plan(START);
  }

  private async learn() {
    try {
      const resp = await fetch(this.url("/reads"), { cache: "no-store" });
      if (!resp.ok) return;
      const { version, next } = (await resp.json()) as { version: string; next: number[] };
      this.version = version;
      const times = new Map<Block, number>();
      for (let i = 0; i < next.length; i += 3) {
        const [from, to, n] = [next[i]!, next[i + 1]!, next[i + 2]!];
        times.set(from, (times.get(from) ?? 0) + n);
        const after = this.next.get(from);
        if (after) after.push([to, n]);
        else this.next.set(from, [[to, n]]);
      }
      for (const [from, after] of this.next) for (const a of after) a[1] /= times.get(from)!;
    } catch (e) {
      console.warn("What the game reads next is not known:", e);
    }
  }

  private url(path: string): string {
    return `/api/games/${encodeURIComponent(this.gameId)}${path}`;
  }

  private blockUrl(b: Block): string {
    const file = b >>> FILE_SHIFT;
    return this.url(`/files/${file}/blocks/${b & ((1 << FILE_SHIFT) - 1)}?v=${encodeURIComponent(this.files[file]?.version ?? "")}`);
  }

  private exists(b: Block): boolean {
    return (b & ((1 << FILE_SHIFT) - 1)) * BLOCK < (this.files[b >>> FILE_SHIFT]?.size ?? 0);
  }

  /** Reads a chunk (a block) for the core. Synchronous. */
  read(file: number, offset: number, length: number): Uint8Array {
    const b: Block = file * 2 ** FILE_SHIFT + offset / BLOCK;
    const data = this.readKept(b, length) ?? this.ahead.get(b) ?? this.readNow(b);
    this.ahead.delete(b);
    this.asked.add(b);
    if (data.length !== length) throw new Error(`reading file ${file} at ${offset}: ${data.length} bytes, not ${length}`);
    this.inARow = this.last !== null && b === this.last + 1 ? this.inARow + 1 : 0;
    if (this.last !== null && this.last !== b) this.pairs?.push(this.last, b);
    this.last = b;
    this.plan(b);
    return data;
  }

  /** The game goes on from elsewhere: from the start, or a loaded state
   * (null). */
  jumped(to: typeof START | null) {
    this.last = to;
    this.inARow = 0;
  }

  /** Asks for the blocks likely to come after `b`, rather than those
   * expected before. */
  private plan(b: Block) {
    const plan: Block[] = [];
    const seen = new Set([b]);
    // The likeliest first, following each on.
    const open: [Block, number][] = [[b, 1]];
    while (open.length > 0 && plan.length < LEARNT_AHEAD) {
      let best = 0;
      for (let i = 1; i < open.length; i++) if (open[i]![1] > open[best]![1]) best = i;
      const [block, likely] = open.splice(best, 1)[0]!;
      if (block !== b) plan.push(block);
      for (const [to, share] of this.next.get(block) ?? []) {
        if (seen.has(to) || likely * share < LIKELY) continue;
        seen.add(to);
        open.push([to, likely * share]);
      }
    }
    if (b !== START) {
      // Further the longer it reads on; little after a jump, which the
      // next one may follow at once.
      const on = Math.min(this.next.has(b) ? READ_AHEAD_KNOWN : READ_AHEAD, 2 ** (this.inARow + 1));
      for (let i = 1; i <= on; i++) if (!seen.has(b + i)) plan.push(b + i);
    }
    this.queue = plan.filter((q) => !this.asked.has(q) && this.exists(q) && !this.isKept(q));
    this.pump();
  }

  private pump() {
    while (this.underWay < AT_ONCE && this.queue.length > 0) {
      const b = this.queue.shift()!;
      this.asked.add(b);
      this.underWay++;
      fetch(this.blockUrl(b))
        .then(async (resp) => {
          if (resp.status !== 200) throw new Error(`HTTP ${resp.status}`);
          this.ahead.set(b, new Uint8Array(await resp.arrayBuffer()));
          // The oldest first (a Map keeps insertion order).
          for (const old of this.ahead.keys()) {
            if (this.ahead.size <= AHEAD_KEPT) break;
            this.ahead.delete(old);
          }
        })
        // The core reads it when it needs it.
        .catch(() => this.asked.delete(b))
        .finally(() => {
          this.underWay--;
          this.pump();
        });
    }
    this.hold(this.underWay > 0);
  }

  /** Asks for a block, and waits for it: for as long as the server cannot
   * be reached, or refuses (a proxy before it, a login that ended), rather
   * than have the game read an error, or zeros, which many do not survive.
   * This worker does nothing else meanwhile; the page says so. */
  private readNow(b: Block): Uint8Array {
    this.hold(true);
    const url = this.blockUrl(b);
    const started = performance.now();
    for (let tries = 0; ; tries++) {
      const got = readOnce(url);
      if (typeof got !== "number") {
        if (tries > 0) this.waitedMs += performance.now() - started;
        if (tries > 1) this.onWait(false);
        return got;
      }
      const passing = got === 0 || got === 401 || got === 403 || got === 408 || got === 429 || got >= 500;
      if (!passing || !canSleep) {
        if (tries > 1) this.onWait(false);
        throw new Error(`reading the disc (${url}): ${got ? `HTTP ${got}` : "no answer"}`);
      }
      // Once may be a hiccup: not worth a word.
      if (tries === 1) this.onWait(true);
      Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, AGAIN_MS[Math.min(tries, AGAIN_MS.length - 1)]);
    }
  }

  /** Tells the server what came after what, since last told. */
  private async tell() {
    if (!this.pairs || this.pairs.length === 0 || !this.version) return;
    const pairs = this.pairs.splice(0, TELL_PAIRS * 2);
    try {
      const resp = await fetch(this.url("/reads"), {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ version: this.version, pairs }),
        keepalive: true,
      });
      // A guest without an account, or other files by now.
      if (!resp.ok && resp.status < 500) this.pairs = null;
    } catch {
      // Lost: it is learnt another time.
    }
  }

  /** The disc goes; resolves once what it learnt is told, or soon. */
  async close() {
    this.closed = true;
    clearInterval(this.timer);
    this.keeper?.terminate();
    this.queue = [];
    await Promise.race([this.tell(), new Promise((r) => setTimeout(r, 2000))]);
  }

  // --- The disc kept on this computer --------------------------------------

  private place(b: Block): number {
    return this.first[b >>> FILE_SHIFT]! + (b & ((1 << FILE_SHIFT) - 1));
  }

  private isKept(b: Block): boolean {
    return !!this.segments?.[Math.floor(this.place(b) / SEGMENT)];
  }

  private readKept(b: Block, length: number): Uint8Array | null {
    if (!this.isKept(b)) return null;
    const at = this.place(b);
    const n = Math.floor(at / SEGMENT);
    const offset = (at % SEGMENT) * BLOCK;
    try {
      this.reader ??= new FileReaderSync();
      return new Uint8Array(this.reader.readAsArrayBuffer(this.segments![n]!.slice(offset, offset + length)));
    } catch (e) {
      // Removed meanwhile (another tab, the browser's settings).
      console.warn("Reading the disc from the server again:", e);
      this.segments![n] = null;
      return null;
    }
  }

  private async openKept() {
    const folder = await discFolder(this.gameId, this.files, false);
    if (!folder) {
      this.report(false, 0);
      return;
    }
    const n = Math.ceil(this.blocks / SEGMENT);
    this.segments = await Promise.all(Array.from({ length: n }, (_, i) => wholeSegment(folder, i, this.blocks)));
    this.startKeeper();
  }

  private report(on: boolean, done: number, error?: string, full = false) {
    this.onKept({ on, done, total: this.blocks * BLOCK, error, full });
  }

  private startKeeper() {
    const keeper = new Worker(new URL("./disc-keeper.ts", import.meta.url), { type: "module" });
    this.keeper = keeper;
    let done = 0;
    const failed = async (message: string, full = false) => {
      if (this.keeper !== keeper) return;
      keeper.terminate();
      this.keeper = null;
      if (full && done === 0) {
        // Nothing of it fits: not tried again at each play, unless asked.
        this.segments = null;
        await removeDiscs(this.gameId).catch(() => undefined);
        this.report(false, 0, message, full);
      } else this.report(true, done, message, full);
    };
    keeper.onerror = (e) => void failed(e.message);
    keeper.onmessage = async (e: MessageEvent<FromKeeper>) => {
      const m = e.data;
      if (this.keeper !== keeper) return;
      if (m.type === "error") return failed(m.message, m.full);
      if (m.type === "progress") {
        done = m.done;
        this.report(true, done);
        return;
      }
      const folder = await discFolder(this.gameId, this.files, false);
      const file = folder && (await wholeSegment(folder, m.n, this.blocks));
      if (this.segments && file) this.segments[m.n] = file;
    };
    keeper.postMessage({ type: "start", gameId: this.gameId, files: this.files } satisfies ToKeeper);
    if (this.held) keeper.postMessage({ type: "hold", on: true } satisfies ToKeeper);
  }

  /** The keeper lets the game's reads go first. */
  private hold(on: boolean) {
    if (on === this.held) return;
    this.held = on;
    this.keeper?.postMessage({ type: "hold", on } satisfies ToKeeper);
  }

  /** Keeps the whole disc on this computer from now on, or no more. */
  async keep(on: boolean) {
    this.keeper?.terminate();
    this.keeper = null;
    if (on) {
      try {
        await discFolder(this.gameId, this.files, true);
      } catch (e) {
        console.warn("The disc cannot be kept:", e);
        this.report(false, 0, "this browser has no storage for it (a private window?)");
        return;
      }
      if (this.closed) return;
      await this.openKept();
      return;
    }
    this.segments = null;
    try {
      await removeDiscs(this.gameId);
      this.report(false, 0);
    } catch (e) {
      this.report(false, 0, `it could not be removed: ${e instanceof Error ? e.message : String(e)}`);
    }
  }
}
