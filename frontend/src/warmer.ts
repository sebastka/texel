import type { ToWarm, Warmed } from "./warm-worker";

/** Compiles modules in a worker of its own (warm-worker.ts), for the PS2
 * core's `setWarmer`. */
export class Warmer {
  private worker = new Worker(new URL("./warm-worker.ts", import.meta.url), { type: "module" });
  private waiting = new Map<number, { done: (m: WebAssembly.Module) => void; failed: (e: Error) => void }>();
  private next = 0;
  private broken = false;

  constructor() {
    this.worker.onmessage = (e: MessageEvent<Warmed>) => {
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

  stop() {
    this.worker.terminate();
    this.broken = true;
    for (const w of this.waiting.values()) w.failed(new Error("stopped"));
    this.waiting.clear();
  }
}
