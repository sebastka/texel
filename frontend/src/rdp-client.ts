// The emulation worker's end of the Nintendo 64's drawing worker
// (rdp-worker.ts): starts it with the canvas, sends it what the console's
// module has to draw, and waits for what the game reads back of it.

import type { Half } from "./protocol";
import { ANSWERED, DRAWN, type FromRdp, HEAD, LENGTH, type ToRdp } from "./rdp-worker";

/** All of memory (8 MB), its ninth bits, and some. */
const ANSWER_WORDS = 2_500_000;
/** How long an answer is waited for (ms). */
const ANSWER_MS = 10_000;
/** Pictures sent and not drawn yet past which emulation waits. */
const MOST_AHEAD = 2;

/** Whether the drawing can be elsewhere: memory is shared with it, and there
 * is a core for it. */
export const canDrawElsewhere = () => typeof SharedArrayBuffer !== "undefined" && (self as unknown as DedicatedWorkerGlobalScope).crossOriginIsolated && navigator.hardwareConcurrency >= 2;

export class RdpClient {
  onError: (message: string) => void = (m) => console.error("The drawing worker failed:", m);
  /** How long a picture takes to draw there (ms). */
  busyMs = 0;
  private sent = 0;
  private readonly head: Int32Array;
  private shots: ((shot: Blob | null) => void)[] = [];

  private constructor(
    private readonly worker: Worker,
    private readonly shared: SharedArrayBuffer,
    /** The graphics card's name when it draws ("": not said); null: drawn
     * in software. */
    readonly gpu: string | null,
  ) {
    this.head = new Int32Array(shared, 0, HEAD);
    worker.onmessage = (e: MessageEvent<FromRdp>) => this.receive(e.data);
  }

  /** `webgpu`: on the graphics card, unless that fails. */
  static start(canvas: OffscreenCanvas, webgpu: boolean): Promise<RdpClient> {
    const worker = new Worker(new URL("./rdp-worker.ts", import.meta.url), { type: "module" });
    const shared = new SharedArrayBuffer(4 * (HEAD + ANSWER_WORDS));
    return new Promise((resolve, reject) => {
      worker.onmessage = (e: MessageEvent<FromRdp>) => {
        if (e.data.type === "ready") resolve(new RdpClient(worker, shared, e.data.gpu));
        else if (e.data.type === "error") reject(new Error(e.data.message));
      };
      worker.onerror = (e) => reject(new Error(e.message));
      worker.postMessage({ type: "start", canvas, shared, webgpu } satisfies ToRdp, [canvas]);
    });
  }

  /** (A property: the module calls it alone.) */
  readonly send = (words: Uint32Array<ArrayBuffer>, pictures: number) => {
    Atomics.store(this.head, ANSWERED, 0);
    this.sent = (this.sent + pictures) | 0;
    this.worker.postMessage({ type: "message", words, pictures } satisfies ToRdp, [words.buffer]);
  };

  /** What the last message asked for, waited for; undefined: lost. */
  readonly answer = (): Uint32Array | undefined => {
    Atomics.wait(this.head, ANSWERED, 0, ANSWER_MS);
    if (Atomics.load(this.head, ANSWERED) !== 1) return undefined;
    return new Uint32Array(this.shared, 4 * HEAD, Atomics.load(this.head, LENGTH)).slice();
  };

  /** Emulation should wait. */
  get behind(): boolean {
    return ((this.sent - Atomics.load(this.head, DRAWN)) | 0) > MOST_AHEAD;
  }

  present(viewport: { width: number; height: number }, smooth: boolean, hidden: Half | null) {
    this.worker.postMessage({ type: "present", viewport, smooth, hidden } satisfies ToRdp);
  }

  screenshot(): Promise<Blob | null> {
    return new Promise((resolve) => {
      this.shots.push(resolve);
      this.worker.postMessage({ type: "screenshot" } satisfies ToRdp);
    });
  }

  retire() {
    this.shots.splice(0).forEach((done) => done(null));
    this.worker.terminate();
  }

  private receive(m: FromRdp) {
    switch (m.type) {
      case "screenshot":
        this.shots.shift()?.(m.shot);
        break;
      case "busy":
        this.busyMs = m.ms;
        break;
      case "error":
        this.onError(m.message);
        break;
      case "ready":
        break;
    }
  }
}
