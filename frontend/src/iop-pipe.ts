// The IOP's side in a worker of its own (see the core's `IopLink`): the
// emulation worker sends it each epoch's message (16 slices of the EE's
// time) and runs the EE's slices while the IOP's run there; then it takes
// the reply. Both go through pipes in SharedArrayBuffers (vu1-pipe.ts's
// `Pipe`), as frames: a kind, a length, the bytes. An epoch takes a few
// tens of microseconds, so each side spins a while before it sleeps on the
// pipe (Atomics.wait would take as long again to wake it).
//
// No imports but types and vu1-pipe.ts: Node runs this file as it is, for
// the checks in scripts/.

import { Pipe } from "./vu1-pipe";

/** Frame kinds: to the IOP, an epoch's message or the EE's reach into its
 * side; back, their replies, or its failure. */
export const EPOCH = 0;
export const ACCESS = 1;
export const FAILED = 2;

/** Pipe sizes: an epoch's message holds what the SIF moved in it (a few
 * KiB at most). */
export const IOP_PIPE_BYTES = 1 << 20;

/** Polls of the pipe before sleeping on it. */
const SPINS = 20_000;

const HEAD = 5;

/** Header slot (of the pipe back): the IOP's worker's time running epochs
 * (µs, wrapping), for diagnostics. */
const BUSY = 5;

/** Writes a frame, waiting for room. */
function writeFrame(pipe: Pipe, kind: number, bytes: Uint8Array): void {
  const head = new Uint8Array(HEAD);
  head[0] = kind;
  new DataView(head.buffer).setUint32(1, bytes.length, true);
  pipe.write(head);
  pipe.write(bytes);
}

/** Reads exactly `dst`'s length, spinning, then sleeping. */
function readSpinning(pipe: Pipe, dst: Uint8Array): void {
  let off = 0;
  while (off < dst.length) {
    let n = pipe.take(dst.subarray(off));
    for (let k = 0; n === 0 && k < SPINS; k++) n = pipe.take(dst.subarray(off));
    if (n === 0) {
      const seen = pipe.signal();
      n = pipe.take(dst.subarray(off));
      if (n === 0) pipe.waitSignal(seen);
    }
    off += n;
  }
}

/** Reads a frame: its kind and bytes. */
function readFrame(pipe: Pipe): [number, Uint8Array] {
  const head = new Uint8Array(HEAD);
  readSpinning(pipe, head);
  const bytes = new Uint8Array(new DataView(head.buffer).getUint32(1, true));
  readSpinning(pipe, bytes);
  return [head[0]!, bytes];
}

/** The emulation worker's end: the core's `splitIop(send, receive,
 * access)`. */
export class IopLink {
  private readonly toIop: Pipe;
  private readonly toEe: Pipe;
  /** An epoch's reply read while waiting for an access's answer. */
  private kept: Uint8Array | null = null;
  /** Time spent waiting for replies (ms), for diagnostics. */
  waitMs = 0;

  /** The IOP's worker's time running epochs (ms, wrapping past 35 min). */
  busyMs(): number {
    return (Atomics.load(this.toEe.h, BUSY) >>> 0) / 1000;
  }

  constructor(toIop: SharedArrayBuffer, toEe: SharedArrayBuffer) {
    this.toIop = new Pipe(toIop);
    this.toEe = new Pipe(toEe);
  }

  /** An epoch's message (it may view the core's memory: copied at once). */
  send(msg: Uint8Array): void {
    writeFrame(this.toIop, EPOCH, msg);
  }

  /** The last epoch's reply, waiting for it. */
  receive(): Uint8Array {
    if (this.kept) {
      const r = this.kept;
      this.kept = null;
      return r;
    }
    const started = performance.now();
    const [kind, bytes] = this.read();
    this.waitMs += performance.now() - started;
    if (kind !== EPOCH) throw new Error("the IOP's worker answered out of turn");
    return bytes;
  }

  /** The EE reaching into the IOP's side: its answer, once the epoch under
   * way there is done (its reply kept for `receive`). */
  access(request: Uint8Array): Uint8Array {
    writeFrame(this.toIop, ACCESS, request);
    for (;;) {
      const [kind, bytes] = this.read();
      if (kind === ACCESS) return bytes;
      this.kept = bytes;
    }
  }

  private read(): [number, Uint8Array] {
    const frame = readFrame(this.toEe);
    if (frame[0] === FAILED) throw new Error(`the IOP's worker failed: ${new TextDecoder().decode(frame[1])}`);
    return frame;
  }
}

/** The IOP's worker's end: runs messages as they come, forever (until one
 * fails: the emulation worker's next read throws then). */
export function serveIop(
  toIop: SharedArrayBuffer,
  toEe: SharedArrayBuffer,
  epoch: (msg: Uint8Array) => Uint8Array,
  access: (request: Uint8Array) => Uint8Array,
): never {
  const input = new Pipe(toIop);
  const output = new Pipe(toEe);
  let busy = 0;
  try {
    for (;;) {
      const [kind, bytes] = readFrame(input);
      const started = performance.now();
      const reply = kind === EPOCH ? epoch(bytes) : access(bytes);
      busy += performance.now() - started;
      Atomics.store(output.h, BUSY, Math.round(busy * 1000) | 0);
      writeFrame(output, kind === EPOCH ? EPOCH : ACCESS, reply);
    }
  } catch (e) {
    writeFrame(output, FAILED, new TextEncoder().encode(String(e)));
    throw e;
  }
}
