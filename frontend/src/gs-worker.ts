// The PS2's GS on the GPU, in a worker of its own (another core): the
// emulation worker records what each frame asks the GS to draw and sends it
// here (Ps2Emulator.setGsWorker, through gs-client.ts), where a GsWorker
// sets the primitives up, draws them with WebGPU and shows the picture on
// the canvas. Messages are taken in order, none dropped: a save state's
// read of GS memory comes after every frame sent before it.
//
// Should WebGPU fail here, the canvas stays a plain one: the emulation
// worker then draws in software and sends its pictures ("paint").

import { picturesCopied } from "./canvas-format";
import init, { GsWorker } from "./wasm/texel_web_ps2.js";
import { type Painter, painter as makePainter } from "./paint";
import { type Half, HIDDEN_CODES } from "./protocol";
import { Vu1Data } from "./vu1-pipe";

export type ToGs =
  | { type: "start"; canvas: OffscreenCanvas }
  /** A message of `GsLink`'s stream (its first `length` bytes): a frame's
   * drawing, GS memory restored, or cleared. The buffer goes back after
   * ("buffer"), to be used again. */
  | { type: "message"; data: ArrayBuffer; length: number }
  /** Shows the last frame, the canvas sized so, with netplay's hidden half. */
  | { type: "present"; width: number; height: number; smooth: boolean; hidden: Half | null }
  /** GS memory and the CLUT wanted (a save state). */
  | { type: "read"; id: number }
  /** GS memory wanted at once (a game reads it back): into `shared`, whose
   * first word then says so (1, or 2 when it failed). */
  | { type: "fetch"; shared: SharedArrayBuffer; first: number; words: number }
  /** VU1's worker sends its GIF data here directly, through this pipe
   * (vu1-pipe.ts's `Vu1Data`). */
  | { type: "vu1"; data: SharedArrayBuffer }
  /** WebGPU failed here: a picture drawn in software, to paint. */
  | {
      type: "paint";
      pixels: ArrayBuffer;
      width: number;
      height: number;
      viewport: { width: number; height: number };
      smooth: boolean;
      hidden: Half | null;
    };

export type FromGs =
  | { type: "ready"; renderer: string }
  | { type: "failed"; message: string }
  /** A "present" done (the emulation worker counts them, to wait when this
   * worker falls behind); the GPU's counts so far, and the time this worker
   * has been busy (ms). */
  | { type: "presented"; stats: number[] | null; busyMs: number }
  /** And drawn by the graphics card (counted too: it may fall behind). */
  | { type: "drawn" }
  | { type: "state"; id: number; data: ArrayBuffer | null; message?: string }
  /** A message's buffer, back for the next. */
  | { type: "buffer"; data: ArrayBuffer }
  | { type: "error"; message: string };

const scope = self as unknown as DedicatedWorkerGlobalScope;
const post = (msg: FromGs, transfer: Transferable[] = []) => scope.postMessage(msg, transfer);
let gs: GsWorker | null = null;
let canvas: OffscreenCanvas | null = null;
let painter: Painter | null = null;
let vu1Data: Vu1Data | null = null;
/** The browser tells soon when the card is done (`tellsSoon`). */
let told = false;

/** How late a browser may tell that an idle card is done (ms), for frames
 * to wait for it: one that looks only now and then would slow the game. */
const TOLD_WITHIN = 8;
/** Between two pokes at the GPU while a game waits for memory (ms). */
const POKE_MS = 0.25;

/** Pokes at the GPU until the function returned is called: browsers look
 * every few milliseconds only whether it is done. By messages: timers are
 * no quicker than 4 ms. */
function poke(): () => void {
  const { port1, port2 } = new MessageChannel();
  let last = performance.now();
  port1.onmessage = () => {
    const now = performance.now();
    if (now - last >= POKE_MS) {
      last = now;
      gs?.poke();
    }
    port2.postMessage(0);
  };
  port2.postMessage(0);
  return () => port1.close();
}
/** A frame counts as drawn after this long all the same (ms): a card lost
 * must not stop the game. */
const DRAWN_WITHIN = 1_000;

/** Whether the browser tells soon when the card is done: the best of a few
 * tries, nothing else drawing yet here. */
async function tellsSoon(g: GsWorker): Promise<boolean> {
  for (let i = 0; i < 4; i++) {
    const asked = performance.now();
    const answered = await Promise.race([(g.workDone() as Promise<void>).then(() => true), new Promise<boolean>((r) => setTimeout(() => r(false), 100))]);
    if (!answered) return false;
    if (performance.now() - asked <= TOLD_WITHIN) return true;
  }
  return false;
}

/** Says that the last "present" is drawn, once the card is done with it:
 * counted when handed over only, frames would queue up on a card slower
 * than the game, and the picture lag behind the controllers. */
function sayDrawn() {
  if (!gs || !told) {
    post({ type: "drawn" });
    return;
  }
  let said = false;
  const say = () => {
    if (said) return;
    said = true;
    clearTimeout(late);
    post({ type: "drawn" });
  };
  const late = setTimeout(say, DRAWN_WITHIN);
  (gs.workDone() as Promise<void>).then(say, say);
}
/** Time spent on messages before the current one (ms), and when that one
 * started. */
let busyBefore = 0;
let handling = 0;
/** Time busy so far (ms), less what was spent waiting for VU1's data. */
const busy = () => busyBefore + performance.now() - handling - (vu1Data?.waitMs ?? 0);
/** Messages that came while starting, taken once started. */
let waiting: ToGs[] | null = [];

async function start(msg: Extract<ToGs, { type: "start" }>) {
  canvas = msg.canvas;
  await init();
  try {
    gs = await GsWorker.create(canvas, picturesCopied());
    told = await tellsSoon(gs);
    post({ type: "ready", renderer: gs.renderer });
  } catch (err) {
    painter = makePainter(canvas);
    post({ type: "failed", message: String(err) });
  }
  const queued = waiting ?? [];
  waiting = null;
  for (const m of queued) handle(m);
}

function handle(msg: ToGs) {
  // VU1's data out of its pipe, so that VU1's worker never waits for room.
  vu1Data?.drain();
  switch (msg.type) {
    case "vu1": {
      const data = new Vu1Data(msg.data);
      vu1Data = data;
      gs?.setVu1Source((first: number, upto: number) => data.take(first, upto));
      break;
    }
    case "message":
      try {
        gs?.apply(new Uint8Array(msg.data, 0, msg.length));
      } finally {
        post({ type: "buffer", data: msg.data }, [msg.data]);
      }
      break;
    case "present":
      if (gs && canvas) {
        if (canvas.width !== msg.width || canvas.height !== msg.height) {
          canvas.width = msg.width;
          canvas.height = msg.height;
        }
        gs.present(msg.width, msg.height, msg.smooth, msg.hidden ? HIDDEN_CODES[msg.hidden] : 0);
      }
      post({ type: "presented", stats: gs ? Array.from(gs.gpuStats) : null, busyMs: busy() });
      sayDrawn();
      break;
    case "read": {
      const id = msg.id;
      if (!gs) {
        post({ type: "state", id, data: null, message: "the GS is not on the GPU" });
        break;
      }
      (gs.readState() as Promise<Uint8Array>)
        .then((bytes) => {
          const data = bytes.buffer.byteLength === bytes.byteLength ? (bytes.buffer as ArrayBuffer) : (bytes.slice().buffer as ArrayBuffer);
          post({ type: "state", id, data }, [data]);
        })
        .catch((err: unknown) => post({ type: "state", id, data: null, message: String(err) }));
      break;
    }
    case "fetch": {
      const flag = new Int32Array(msg.shared, 0, 1);
      const answer = (value: number) => {
        Atomics.store(flag, 0, value);
        Atomics.notify(flag, 0);
      };
      if (!gs) {
        answer(2);
        break;
      }
      const to = new Uint8Array(msg.shared, 8);
      const stop = poke();
      (gs.readMemory(msg.first, msg.words) as Promise<Uint8Array>)
        .finally(stop)
        .then((bytes) => {
          to.set(bytes);
          answer(1);
        })
        .catch((err: unknown) => {
          answer(2);
          post({ type: "error", message: `GS memory not read back: ${String(err)}` });
        });
      break;
    }
    case "paint":
      painter?.paint(new Uint8ClampedArray(msg.pixels), msg.width, msg.height, msg.viewport, msg.smooth, msg.hidden);
      post({ type: "presented", stats: null, busyMs: busy() });
      post({ type: "drawn" });
      break;
    case "start":
      break;
  }
}

scope.onmessage = (e: MessageEvent<ToGs>) => {
  const msg = e.data;
  handling = performance.now();
  try {
    if (msg.type === "start") {
      start(msg).catch((err: unknown) => post({ type: "error", message: String(err) }));
      return;
    }
    if (waiting) {
      waiting.push(msg);
      return;
    }
    handle(msg);
  } catch (err) {
    post({ type: "error", message: String(err) });
  } finally {
    busyBefore += performance.now() - handling;
  }
};
