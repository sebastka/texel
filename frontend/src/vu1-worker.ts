// VU1, in a worker of its own (another core): the emulation worker hands it
// the core's queued VU1 work through vu1-pipe.ts, and waits for what VU1 sent
// the GIF at the core's syncs. VU1 runs while the EE goes on.

import init, { setVuWarmer, Vu1Worker } from "./wasm/texel_web_ps2.js";
import { fail, serve } from "./vu1-pipe";
import { optimisesLate, Warmer } from "./warmer";

export interface ToVu1 {
  ops: SharedArrayBuffer;
  records: SharedArrayBuffer;
  /** VU1's microprograms compiled to WebAssembly, as the emulation worker's. */
  compiler: boolean;
  /** Where VU1's GIF data goes, when it goes to the GS worker directly
   * (vu1-pipe.ts's `Vu1Data` reads it there). */
  gsData?: SharedArrayBuffer;
}

const scope = self as unknown as DedicatedWorkerGlobalScope;

scope.onmessage = (e: MessageEvent<ToVu1>) => {
  const { ops, records, compiler, gsData } = e.data;
  init()
    .then(async () => {
      if (compiler && optimisesLate) {
        // Its programs optimised while they run (it cannot get anything
        // back once it blocks, and does not need to).
        const warmer = new Warmer();
        await Promise.race([warmer.loaded, new Promise((done) => setTimeout(done, 5_000))]);
        setVuWarmer(warmer.optimise);
      }
      const vu1 = new Vu1Worker();
      if (compiler) vu1.setCompiler(true);
      if (gsData) vu1.setSplit(true);
      // Loaded: the emulation worker may block on the pipe from now on (its
      // blocking earlier would stall this worker's loading, which goes
      // through it).
      scope.postMessage("ready");
      // Blocks this worker for good: it waits on the pipe between batches.
      serve(ops, records, (batch) => vu1.process(batch), gsData ? { pipe: gsData, last: () => vu1.gsData() } : undefined, {
        room: (length) => vu1.room(length),
        run: (length) => vu1.processRoom(length),
      });
    })
    .catch((err: unknown) => {
      fail(records);
      console.error("VU1's worker failed:", err);
    });
};
