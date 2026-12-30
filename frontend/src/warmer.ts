import type { Loaded, ToOptimise, ToWarm, Warmed } from "./warm-worker";

/** Whether VU programs run sooner at full speed when a `Warmer` optimises
 * them: in Firefox. Chromium optimises them soon enough by itself, and what
 * it made this way was slower in one run of five. */
export const optimisesLate = /Firefox\//.test(navigator.userAgent);

/** Compiles modules in a worker of its own (warm-worker.ts), for the PS2
 * core's `setWarmer`, and has VU programs optimised there, for its
 * `setVuWarmer`. */
export class Warmer {
  private worker = new Worker(new URL("./warm-worker.ts", import.meta.url), { type: "module" });
  private waiting = new Map<number, { done: (m: WebAssembly.Module) => void; failed: (e: Error) => void }>();
  private next = 0;
  private broken = false;
  private settle = () => {};
  /** Its worker has loaded, or will not. A worker's own workers load through
   * it: one that blocks for good waits for this first. */
  readonly loaded = new Promise<void>((resolve) => (this.settle = resolve));

  constructor() {
    this.worker.onmessage = (e: MessageEvent<Warmed | Loaded>) => {
      if (e.data === "loaded") return this.settle();
      const { number, module } = e.data;
      const w = this.waiting.get(number);
      this.waiting.delete(number);
      if (module) w?.done(module);
      else w?.failed(new Error("not compiled"));
    };
    this.worker.onerror = () => {
      this.broken = true;
      this.stop();
    };
  }

  /** `bytes` compiled (rejected: compile it here). */
  compile = (bytes: Uint8Array<ArrayBuffer>): Promise<WebAssembly.Module> => {
    if (this.broken) return Promise.reject(new Error("no worker"));
    const number = this.next++;
    return new Promise((done, failed) => {
      this.waiting.set(number, { done, failed });
      this.worker.postMessage({ number, module: bytes } satisfies ToWarm, [bytes.buffer]);
    });
  };

  /** Has a VU program optimised (`bytes`: its module's length). */
  optimise = (program: WebAssembly.Module, bytes: number): void => {
    if (!this.broken) this.worker.postMessage({ program, bytes } satisfies ToOptimise);
  };

  stop() {
    this.settle();
    this.worker.terminate();
    this.broken = true;
    for (const w of this.waiting.values()) w.failed(new Error("stopped"));
    this.waiting.clear();
  }
}
