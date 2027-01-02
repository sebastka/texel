// The Nintendo 64's RDP in a worker of its own (another core): the emulation
// worker sends the commands a game gives it, and what they need of memory,
// through rdp-client.ts; this one draws, on the graphics card (WebGPU) or in
// software, the same to the last bit, and shows the pictures on the canvas.
// Messages are taken in order, none dropped: each once the one before is
// done, which on the card may have to wait for it.

import { type Painter, painter as makePainter } from "./paint";
import type { Half } from "./protocol";
import init, { RdpDrawer, RdpGpuDrawer, type RdpPoker } from "./wasm/texel_web_n64.js";

/** What `shared` begins with, in words: whether an answer is there (1, or 2
 * when it failed), how long it is, and how many pictures were drawn; the
 * answer follows. */
export const ANSWERED = 0;
export const LENGTH = 1;
export const DRAWN = 2;
export const HEAD = 4;

export type ToRdp =
  | { type: "start"; canvas: OffscreenCanvas; shared: SharedArrayBuffer; webgpu: boolean }
  /** Of `texel_n64::away`: shows so many pictures. */
  | { type: "message"; words: Uint32Array<ArrayBuffer>; pictures: number }
  /** Shows the last picture, the canvas sized so, with netplay's hidden
   * half. */
  | { type: "present"; viewport: { width: number; height: number }; smooth: boolean; hidden: Half | null }
  | { type: "screenshot" };
export type FromRdp =
  /** The card's name when it draws ("": the browser does not say), or
   * null: drawn in software. */
  | { type: "ready"; gpu: string | null }
  | { type: "screenshot"; shot: Blob | null }
  /** How long a picture takes to draw (ms), now and then. */
  | { type: "busy"; ms: number }
  | { type: "error"; message: string };

const scope = self as unknown as DedicatedWorkerGlobalScope;
const post = (msg: FromRdp) => scope.postMessage(msg);

/** Draws: in software, or on the card. */
let soft: RdpDrawer | null = null;
let card: RdpGpuDrawer | null = null;
let poker: RdpPoker | null = null;
/** The last picture that came from the card, and how many did. */
let picture: { pixels: Uint8ClampedArray<ArrayBuffer>; width: number; height: number } | null = null;
let came = 0;
/** Told when the next one comes. */
let arrived: (() => void) | null = null;
/** The card's picture before the one being drawn: awaited, so that no more
 * than one is on its way. */
let pending: Promise<void> | null = null;
let painter: Painter | null = null;
let head: Int32Array | null = null;
let answers: Uint32Array | null = null;
/** What is on the canvas, not to paint it again. */
let painted = "";
/** How the page last asked for it. */
let shown: Extract<ToRdp, { type: "present" }> | null = null;
let spent = 0;
let counted = 0;

function say(value: number) {
  if (!head) return;
  Atomics.store(head, ANSWERED, value);
  Atomics.notify(head, ANSWERED);
}

/** Between two pokes at the card while it is waited for (ms). */
const POKE_MS = 0.25;
/** What waits for the card. */
let waits = 0;
let poked = 0;
// Browsers look every few milliseconds only whether it is done, unless it is
// given more. By messages: timers are no quicker than 4 ms.
const again = new MessageChannel();
again.port1.onmessage = () => {
  if (!waits) return;
  const now = performance.now();
  if (now - poked >= POKE_MS) {
    poked = now;
    poker?.poke();
  }
  again.port2.postMessage(0);
};

function onCard<T>(what: Promise<T>): Promise<T> {
  if (!waits++) again.port2.postMessage(0);
  return what.finally(() => waits--);
}

/** A picture from the card. */
function receive(pixels: Uint8ClampedArray<ArrayBuffer>, width: number, height: number) {
  picture = { pixels, width, height };
  came++;
  arrived?.();
  arrived = null;
  paint();
}

/** How many pictures were drawn that were not the same again. */
const changed = () => (card ? came : (soft?.changed ?? 0));

function paint() {
  if (!painter || !shown) return;
  const { viewport, smooth, hidden } = shown;
  const now = [changed(), viewport.width, viewport.height, smooth, hidden].join();
  if (now === painted) return;
  if (!card && soft?.width) picture = { pixels: soft.frame() as Uint8ClampedArray<ArrayBuffer>, width: soft.width, height: soft.height };
  if (!picture) return;
  painted = now;
  painter.paint(picture.pixels, picture.width, picture.height, viewport, smooth, hidden);
}

async function take(words: Uint32Array, pictures: number) {
  const started = performance.now();
  const answer = card ? await onCard(card.take(words)) : soft!.take(words);
  if (answer) {
    answers!.set(answer);
    Atomics.store(head!, LENGTH, answer.length);
    say(1);
  }
  if (card && pictures) {
    if (pending) await onCard(pending);
    const all = card.changed;
    pending = came >= all ? null : new Promise((resolve) => (arrived = resolve));
  }
  spent += performance.now() - started;
  if (!pictures) return;
  Atomics.add(head!, DRAWN, pictures);
  Atomics.notify(head!, DRAWN);
  counted += pictures;
  if (counted >= 30) {
    post({ type: "busy", ms: spent / counted });
    spent = counted = 0;
  }
}

async function handle(msg: ToRdp) {
  switch (msg.type) {
    case "message":
      await take(msg.words, msg.pictures);
      break;
    case "present":
      shown = msg;
      paint();
      break;
    case "screenshot":
      // (Of all that was sent.)
      if (pending) await onCard(pending);
      paint();
      post({ type: "screenshot", shot: (await painter?.screenshot()) ?? null });
      break;
    case "start":
      await start(msg);
      break;
  }
}

async function start(msg: Extract<ToRdp, { type: "start" }>) {
  head = new Int32Array(msg.shared, 0, HEAD);
  answers = new Uint32Array(msg.shared, 4 * HEAD);
  await init();
  if (msg.webgpu) {
    try {
      card = await RdpGpuDrawer.start(receive);
      poker = card.poker();
    } catch (e) {
      console.warn("Drawing on the graphics card failed, drawing in software:", e);
    }
  }
  if (!card) soft = new RdpDrawer();
  painter = makePainter(msg.canvas);
  post({ type: "ready", gpu: card ? card.adapter : null });
}

/** Messages to take, and whether one is being taken. */
const queue: ToRdp[] = [];
let busy = false;

async function run() {
  if (busy) return;
  busy = true;
  for (let msg = queue.shift(); msg; msg = queue.shift()) {
    try {
      // (In software nothing waits: the next is taken at once.)
      await handle(msg);
    } catch (err) {
      // (Who waits for an answer is told there is none.)
      say(2);
      post({ type: "error", message: String(err) });
    }
  }
  busy = false;
}

scope.onmessage = (e: MessageEvent<ToRdp>) => {
  queue.push(e.data);
  void run();
};
