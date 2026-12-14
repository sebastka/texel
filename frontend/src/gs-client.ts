// The emulation worker's end of the PS2's GS worker (gs-worker.ts): starts
// it with the canvas, hands it what each frame recorded
// (Ps2Emulator.setGsWorker's `send` and `read`), asks it to show frames,
// and counts the frames it has not shown yet, so that emulation waits for it
// rather than piling its work up.

import type { FromGs, ToGs } from "./gs-worker";

/** Frames sent and not shown yet past which emulation waits. */
const MOST_AHEAD = 2;

export class GsClient {
  readonly renderer: string;
  /** The GPU's counts after the last frame shown (see `GsWorker.gpuStats`). */
  stats: number[] | null = null;
  /** Called with the GS worker's errors. */
  onError: (message: string) => void = (m) => console.error("The GS worker failed:", m);
  private ahead = 0;
  private reads = new Map<number, { resolve: (b: Uint8Array) => void; reject: (e: Error) => void }>();
  private nextRead = 0;
  private caughtUp: (() => void) | null = null;
  /** Buffers back from the GS worker, for the next messages (a new one of
   * several megabytes each frame would be allocated and zeroed each time). */
  private spare: ArrayBuffer[] = [];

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

  /** Shows the last frame sent, sized so. */
  present(width: number, height: number, smooth: boolean) {
    this.ahead++;
    this.worker.postMessage({ type: "present", width, height, smooth } satisfies ToGs);
  }

  /** Too many frames not shown yet: emulation should wait (`whenCaughtUp`). */
  get behind(): boolean {
    return this.ahead > MOST_AHEAD;
  }

  /** Frames sent and not shown yet. */
  get unshown(): number {
    return this.ahead;
  }

  /** Resolves once the GS worker is no longer `behind`. */
  whenCaughtUp(): Promise<void> {
    if (!this.behind) return Promise.resolve();
    return new Promise((r) => (this.caughtUp = r));
  }

  private receive(m: FromGs) {
    switch (m.type) {
      case "presented":
        this.ahead = Math.max(0, this.ahead - 1);
        if (m.stats) this.stats = m.stats;
        if (this.caughtUp && !this.behind) {
          const r = this.caughtUp;
          this.caughtUp = null;
          r();
        }
        break;
      case "state": {
        const read = this.reads.get(m.id);
        this.reads.delete(m.id);
        if (m.data) read?.resolve(new Uint8Array(m.data));
        else read?.reject(new Error(m.message ?? "GS memory not read"));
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
