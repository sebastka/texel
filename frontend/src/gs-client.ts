// The emulation worker's end of the PS2's GS worker (gs-worker.ts): starts
// it with the canvas, hands it what each frame recorded
// (Ps2Emulator.setGsWorker's `send` and `read`), asks it to show frames,
// and counts the frames it has not shown yet, so that emulation waits for it
// rather than piling its work up.

import type { FromGs, ToGs } from "./gs-worker";
import type { Half } from "./protocol";

/** Frames sent and not handed to the graphics card yet past which emulation
 * waits. */
const MOST_AHEAD = 2;
/** Frames sent and not drawn by the card yet past which it waits too: fewer
 * leave the card idle at times (at 2, Kya lost a quarter of its speed); a
 * card that keeps up has one or two. */
const MOST_UNDRAWN = 5;

const GS_MEMORY_BYTES = 4 << 20;
/** How long a game's readback waits for the GS worker (ms). */
const FETCH_MS = 5_000;

export class GsClient {
  readonly renderer: string;
  /** The GPU's counts after the last frame shown (see `GsWorker.gpuStats`). */
  stats: number[] | null = null;
  /** How long the GS worker had been busy at that frame (ms). */
  busyMs = 0;
  /** Called with the GS worker's errors. */
  onError: (message: string) => void = (m) => console.error("The GS worker failed:", m);
  private ahead = 0;
  private undrawn = 0;
  private reads = new Map<number, { resolve: (b: Uint8Array) => void; reject: (e: Error) => void }>();
  private nextRead = 0;
  private retired = false;
  private caughtUp: (() => void) | null = null;
  /** Buffers back from the GS worker, for the next messages (a new one of
   * several megabytes each frame would be allocated and zeroed each time). */
  private spare: ArrayBuffer[] = [];

  /** `fetch`'s flag (a word, and one unused), then GS memory. */
  private shared: SharedArrayBuffer | null = null;
  /** A fetch got no answer: no more are asked for (each would wait). */
  private fetchLost = false;
  /** Readbacks fetched, and the time spent waiting for them (ms), for
   * diagnostics. */
  fetches = 0;
  fetchMs = 0;

  private constructor(
    private readonly worker: Worker,
    renderer: string,
  ) {
    this.renderer = renderer;
    worker.onmessage = (e: MessageEvent<FromGs>) => this.receive(e.data);
  }

  /** Starts the GS worker on `canvas` (transferred to it): rejects when
   * WebGPU fails there, the worker then keeping the canvas as a plain one
   * (`paintElsewhere`). */
  static start(canvas: OffscreenCanvas): Promise<GsClient> {
    const worker = new Worker(new URL("./gs-worker.ts", import.meta.url), { type: "module" });
    return new Promise((resolve, reject) => {
      worker.onmessage = (e: MessageEvent<FromGs>) => {
        const m = e.data;
        if (m.type === "ready") resolve(new GsClient(worker, m.renderer));
        else if (m.type === "failed" || m.type === "error") reject(Object.assign(new Error(m.message), { worker }));
      };
      worker.postMessage({ type: "start", canvas } satisfies ToGs, [canvas]);
    });
  }

  /** Hands a message of the emulator's stream over (`bytes` may view the
   * core's memory: copied here at once). */
  send(bytes: Uint8Array) {
    let data = this.spare.pop();
    if (!data || data.byteLength < bytes.length) {
      // Room to grow: frames vary.
      data = new ArrayBuffer(Math.ceil((bytes.length * 1.25) / 65536) * 65536);
    }
    new Uint8Array(data, 0, bytes.length).set(bytes);
    this.worker.postMessage({ type: "message", data, length: bytes.length } satisfies ToGs, [data]);
  }

  /** VU1's worker sends its GIF data to the GS worker directly, through
   * this pipe (vu1-pipe.ts's `Vu1Data`): before any frame that places it. */
  attachVu1(data: SharedArrayBuffer) {
    this.worker.postMessage({ type: "vu1", data } satisfies ToGs);
  }

  /** GS memory and the CLUT, after everything sent so far. */
  read(): Promise<Uint8Array> {
    const id = this.nextRead++;
    return new Promise((resolve, reject) => {
      this.reads.set(id, { resolve, reject });
      this.worker.postMessage({ type: "read", id } satisfies ToGs);
    });
  }

  /** `words` words of GS memory from `first` on, after everything sent so
   * far, waiting for them (a game reads it back in the middle of a frame);
   * null when they cannot be had. Valid until the next call: the core
   * copies them at once. */
  fetch(first: number, words: number): Uint8Array | null {
    if (this.fetchLost) return null;
    this.shared ??= new SharedArrayBuffer(8 + GS_MEMORY_BYTES);
    const flag = new Int32Array(this.shared, 0, 1);
    Atomics.store(flag, 0, 0);
    const started = performance.now();
    this.worker.postMessage({ type: "fetch", shared: this.shared, first, words } satisfies ToGs);
    Atomics.wait(flag, 0, 0, FETCH_MS);
    this.fetches++;
    this.fetchMs += performance.now() - started;
    if (Atomics.load(flag, 0) === 1) return new Uint8Array(this.shared, 8, 4 * words);
    this.fetchLost = true;
    this.onError("the GS worker did not give its memory back: what the game reads from it will be missing");
    return null;
  }

  /** Shows the last frame sent, sized so, with netplay's hidden half. */
  present(width: number, height: number, smooth: boolean, hidden: Half | null = null) {
    this.ahead++;
    this.undrawn++;
    this.worker.postMessage({ type: "present", width, height, smooth, hidden } satisfies ToGs);
  }

  /** Too many frames not shown yet: emulation should wait (`whenCaughtUp`). */
  get behind(): boolean {
    return this.ahead > MOST_AHEAD || this.undrawn > MOST_UNDRAWN;
  }

  /** Frames sent and not drawn yet. */
  get unshown(): number {
    return this.undrawn;
  }

  /** Resolves once the GS worker and the card are no longer `behind`. */
  whenCaughtUp(): Promise<void> {
    if (!this.behind) return Promise.resolve();
    return new Promise((r) => (this.caughtUp = r));
  }

  /** No longer used: the worker ends, once it has answered the reads asked
   * for (a save state being made). */
  retire() {
    this.retired = true;
    if (!this.reads.size) this.worker.terminate();
  }

  private tellCaughtUp() {
    if (!this.caughtUp || this.behind) return;
    const r = this.caughtUp;
    this.caughtUp = null;
    r();
  }

  private receive(m: FromGs) {
    switch (m.type) {
      case "presented":
        this.ahead = Math.max(0, this.ahead - 1);
        if (m.stats) this.stats = m.stats;
        this.busyMs = m.busyMs;
        this.tellCaughtUp();
        break;
      case "drawn":
        this.undrawn = Math.max(0, this.undrawn - 1);
        this.tellCaughtUp();
        break;
      case "state": {
        const read = this.reads.get(m.id);
        this.reads.delete(m.id);
        if (m.data) read?.resolve(new Uint8Array(m.data));
        else read?.reject(new Error(m.message ?? "GS memory not read"));
        if (this.retired) this.retire();
        break;
      }
      case "buffer":
        if (this.spare.length < 4) this.spare.push(m.data);
        break;
      case "error":
        this.onError(m.message);
        break;
      default:
        break;
    }
  }
}
