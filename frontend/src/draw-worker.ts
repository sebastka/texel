// The PlayStation's scaled picture, drawn in its own worker (another core):
// the emulation worker records its drawing (Emulator.takeDrawing) and sends
// it here, where a Replayer draws it in software and paints the canvas, or
// has the GPU draw it and show it (WebGPU; the native VRAM drawn here, in
// software, for the textures the GPU reads).
// Each message carries every recording since the last one acknowledged:
// none is dropped (they change what is drawn next), only pictures are.
// Deferred, the native resolution is drawn here too, and the emulation
// worker fetches it when the core reads VRAM ("vram": answered through
// shared memory, which it waits on).

import { picturesCopied } from "./canvas-format";
import init, { Replayer } from "./wasm/texel_web.js";
import { type Painter, painter as makePainter } from "./paint";
import { HIDDEN_CODES, type Half } from "./protocol";

export type ToDrawer =
  /** `gpu`: on the GPU if it can (else in software). */
  | { type: "start"; canvas: OffscreenCanvas; gpu: boolean }
  | {
      type: "draw";
      drawings: ArrayBuffer[];
      viewport: { width: number; height: number };
      smooth: boolean;
      hidden: Half | null;
      /** A screenshot wanted (PNG): for a save state. */
      screenshot: boolean;
    }
  /** The native VRAM wanted: after `drawings`, `commands` (for
   * `applyCommands`); written to `shared` from byte 8, then its first
   * 32 bits set (1, or 2: failed) and notified. */
  | { type: "vram"; drawings: ArrayBuffer[]; commands: ArrayBuffer; shared: SharedArrayBuffer };

/** "ready": started, on the GPU (its adapter's name, empty when the
 * browser does not tell) or in software (null). "drawn": ready for more;
 * `ms`: what drawing took. */
export type FromDrawer =
  | { type: "ready"; gpu: string | null }
  | { type: "drawn"; ms: number; screenshot: Blob | null }
  | { type: "error"; message: string };

const scope = self as unknown as DedicatedWorkerGlobalScope;
let replayer: Replayer | null = null;
let painter: Painter | null = null;
/** On the GPU: the canvas, which it shows pictures on. */
let gpuCanvas: OffscreenCanvas | null = null;
/** This module's memory, where the replayer's pictures are. */
let memory: WebAssembly.Memory | null = null;

async function draw(msg: Extract<ToDrawer, { type: "draw" }>) {
  if (!replayer) return;
  const started = performance.now();
  for (const d of msg.drawings) if (d.byteLength > 0) replayer.apply(new Uint8Array(d));
  if (gpuCanvas) {
    const { width, height } = msg.viewport;
    if (gpuCanvas.width !== width || gpuCanvas.height !== height) {
      gpuCanvas.width = width;
      gpuCanvas.height = height;
    }
    replayer.present(width, height, msg.smooth, msg.hidden ? HIDDEN_CODES[msg.hidden] : 0);
    scope.postMessage({ type: "drawn", ms: performance.now() - started, screenshot: null } satisfies FromDrawer);
    return;
  }
  if (!painter) return;
  // The 15-bit picture, unconverted, where the painter takes it (WebGL);
  // else RGBA (24-bit pictures, a 2D canvas).
  const layout = painter.takes15 && memory ? replayer.picture() : undefined;
  if (layout && memory) painter.paint15(memory.buffer, layout, msg.viewport, msg.smooth, msg.hidden);
  else {
    replayer.render();
    const pixels = replayer.frame() as Uint8ClampedArray<ArrayBuffer>;
    painter.paint(pixels, replayer.frameWidth, replayer.frameHeight, msg.viewport, msg.smooth, msg.hidden);
  }
  const ms = performance.now() - started;
  const screenshot = msg.screenshot ? await painter.screenshot() : null;
  scope.postMessage({ type: "drawn", ms, screenshot } satisfies FromDrawer);
}

/** Answers a fetch of the native VRAM (see `ToDrawer`'s "vram"). */
function vram(msg: Extract<ToDrawer, { type: "vram" }>) {
  const flag = new Int32Array(msg.shared, 0, 1);
  let answer = 2;
  try {
    if (replayer) {
      for (const d of msg.drawings) if (d.byteLength > 0) replayer.apply(new Uint8Array(d));
      replayer.applyCommands(new Uint8Array(msg.commands));
      const native = replayer.nativeVram();
      new Uint16Array(msg.shared, 8, native.length).set(native);
      answer = 1;
    }
  } finally {
    Atomics.store(flag, 0, answer);
    Atomics.notify(flag, 0);
  }
}

async function start(msg: Extract<ToDrawer, { type: "start" }>) {
  memory = (await init()).memory;
  if (msg.gpu) {
    try {
      replayer = await Replayer.withGpu(msg.canvas, picturesCopied());
      gpuCanvas = msg.canvas;
    } catch (e) {
      console.warn("Drawing on the GPU failed, drawing in software:", e);
    }
  }
  if (!gpuCanvas) {
    replayer = new Replayer();
    painter = makePainter(msg.canvas);
  }
  const gpu = gpuCanvas ? (replayer?.renderer ?? "") : null;
  scope.postMessage({ type: "ready", gpu } satisfies FromDrawer);
}

scope.onmessage = (e: MessageEvent<ToDrawer>) => {
  const msg = e.data;
  if (msg.type === "vram") {
    vram(msg);
    return;
  }
  if (msg.type === "start") {
    void start(msg).catch((err: unknown) => scope.postMessage({ type: "error", message: String(err) } satisfies FromDrawer));
    return;
  }
  draw(msg).catch((err: unknown) => scope.postMessage({ type: "error", message: String(err) } satisfies FromDrawer));
};
