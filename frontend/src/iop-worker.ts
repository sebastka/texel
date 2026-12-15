// The IOP's side, in a worker of its own (another core): the emulation
// worker hands it each epoch's message through iop-pipe.ts and runs the
// EE's slices meanwhile. It reads the disc itself (synchronously: this
// worker never goes back to its event loop once it serves).

import init, { IopWorker } from "./wasm/texel_web_ps2.js";
import { serveIop } from "./iop-pipe";

export interface ToIop {
  toIop: SharedArrayBuffer;
  toEe: SharedArrayBuffer;
  bios: Uint8Array;
  /** The core's `splitIop` bytes. */
  machine: Uint8Array;
  compiler: boolean;
  /** The disc, as the emulation worker's `insertDisc` took it: each file's
   * URL, read by ranges. */
  disc?: { cue?: string; names: string[]; sizes: number[]; urls: string[] };
}

function readRange(url: string, offset: number, length: number): Uint8Array {
  const xhr = new XMLHttpRequest();
  xhr.open("GET", url, false);
  xhr.responseType = "arraybuffer";
  xhr.setRequestHeader("Range", `bytes=${offset}-${offset + length - 1}`);
  xhr.send();
  if (xhr.status !== 206 && xhr.status !== 200) throw new Error(`reading ${url} at ${offset}: HTTP ${xhr.status}`);
  const data = new Uint8Array(xhr.response as ArrayBuffer);
  // A server ignoring Range sends the whole file.
  return xhr.status === 200 ? data.subarray(offset, offset + length) : data;
}

const scope = self as unknown as DedicatedWorkerGlobalScope;

scope.onmessage = (e: MessageEvent<ToIop>) => {
  const m = e.data;
  init()
    .then(() => {
      const iop = new IopWorker(m.bios, m.machine);
      iop.setCompiler(m.compiler);
      if (m.disc) {
        const urls = m.disc.urls;
        iop.putDisc(m.disc.cue, m.disc.names, Float64Array.from(m.disc.sizes), (file: number, offset: number, length: number) =>
          readRange(urls[file]!, offset, length),
        );
      }
      scope.postMessage("ready");
      serveIop(
        m.toIop,
        m.toEe,
        (msg) => iop.epoch(msg),
        (request) => iop.access(request),
      );
    })
    .catch((err: unknown) => {
      console.error("The IOP's worker failed:", err);
      scope.postMessage({ error: String(err) });
    });
};
