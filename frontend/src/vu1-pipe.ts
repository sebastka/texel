// VU1 in a worker of its own (see the core's vu1q): the emulation worker
// sends it batches of operations and, at a sync, waits for what they sent the
// GIF (records). Both go through pipes in SharedArrayBuffers, waited on with
// Atomics.wait: the emulation worker blocks at a sync, as the core expects
// (the records are replayed before the EE goes on), and VU1's worker blocks
// between batches.
//
// No imports and only erasable types: Node runs this file as it is, for the
// checks in scripts/.

/** Header slots (Int32): the reader's and writer's offsets, a counter bumped
 * on every change (what both sides wait on); on the records pipe, batches
 * done and whether VU1's worker failed. */
const READ = 0;
const WRITE = 1;
const SIGNAL = 2;
const DONE = 3;
const FAILED = 4;
/** VU1's worker's time running batches (ms, rounded), for diagnostics. */
const BUSY = 5;
const HEADER = 32;

/** What the pipes' offsets are multiples of, when their messages are
 * (`padded`): V8 copies shared memory a word at a time only between
 * addresses aligned alike, else byte by byte, several times slower (VU1's
 * data is megabytes a frame). */
const ALIGN = 8;

/** `n` rounded up to `ALIGN`. */
export function padded(n: number): number {
  return (n + ALIGN - 1) & -ALIGN;
}

/** `src` with its length `padded`: a view going on in its buffer where it
 * can (what is there is skipped at the other end), else a copy. */
export function padTo(src: Uint8Array): Uint8Array {
  const n = padded(src.length);
  if (n === src.length) return src;
  if (src.byteOffset + n <= src.buffer.byteLength) return new Uint8Array(src.buffer, src.byteOffset, n);
  const out = new Uint8Array(n);
  out.set(src);
  return out;
}

/** One-way bytes, one writer, one reader. */
export class Pipe {
  readonly h: Int32Array;
  readonly data: Uint8Array;

  static create(bytes: number): SharedArrayBuffer {
    return new SharedArrayBuffer(HEADER + bytes);
  }

  constructor(buffer: SharedArrayBuffer) {
    this.h = new Int32Array(buffer, 0, HEADER / 4);
    this.data = new Uint8Array(buffer, HEADER);
  }

  signal(): number {
    return Atomics.load(this.h, SIGNAL);
  }

  /** Waits for the other side to change something (from `seen`). */
  waitSignal(seen: number, ms = Infinity): void {
    Atomics.wait(this.h, SIGNAL, seen, ms);
  }

  bump(): void {
    Atomics.add(this.h, SIGNAL, 1);
    Atomics.notify(this.h, SIGNAL);
  }

  used(): number {
    const cap = this.data.length;
    return (Atomics.load(this.h, WRITE) - Atomics.load(this.h, READ) + cap) % cap;
  }

  /** Writes what fits of `src` (`ALIGN` bytes stay free, so that the
   * offsets stay aligned): how much. */
  put(src: Uint8Array): number {
    const cap = this.data.length;
    const n = Math.min(cap - ALIGN - this.used(), src.length);
    if (n === 0) return 0;
    const w = Atomics.load(this.h, WRITE);
    const first = Math.min(n, cap - w);
    this.data.set(src.subarray(0, first), w);
    this.data.set(src.subarray(first, n), 0);
    Atomics.store(this.h, WRITE, (w + n) % cap);
    this.bump();
    return n;
  }

  /** Reads up to `dst`'s length: how much. */
  take(dst: Uint8Array): number {
    const cap = this.data.length;
    const n = Math.min(this.used(), dst.length);
    if (n === 0) return 0;
    const r = Atomics.load(this.h, READ);
    const first = Math.min(n, cap - r);
    dst.set(this.data.subarray(r, r + first), 0);
    dst.set(this.data.subarray(0, n - first), first);
    Atomics.store(this.h, READ, (r + n) % cap);
    this.bump();
    return n;
  }

  /** Writes all of `src`, waiting for room (`stalled`: called meanwhile). */
  write(src: Uint8Array, stalled?: () => void): void {
    let off = 0;
    while (off < src.length) {
      const seen = this.signal();
      const n = this.put(src.subarray(off));
      off += n;
      if (n === 0) {
        stalled?.();
        this.waitSignal(seen, stalled ? 1 : Infinity);
      }
    }
  }

  /** Reads exactly `dst`'s length, waiting for it. */
  read(dst: Uint8Array): void {
    let off = 0;
    while (off < dst.length) {
      const seen = this.signal();
      const n = this.take(dst.subarray(off));
      off += n;
      if (n === 0) this.waitSignal(seen);
    }
  }
}

/** Pipe sizes: batches are about 64 KiB; records can be ten times that.
 * VU1's GIF data, when it goes to the GS worker directly, waits there for
 * the frame that places it (up to a few frames' worth). */
export const OPS_BYTES = 8 << 20;
export const RECORDS_BYTES = 16 << 20;
export const GS_DATA_BYTES = 64 << 20;

/** The emulation worker's end: the core's `setVu1Worker(send, wait)`, with
 * `wait` given its argument. */
export class Vu1Link {
  readonly ops: Pipe;
  readonly records: Pipe;
  private sent = 0;
  /** Time spent sending and waiting (ms), for diagnostics. */
  sendMs = 0;
  waitMs = 0;
  /** Records drained, not handed over yet. */
  private got = new Uint8Array(1 << 20);
  private len = 0;

  constructor(ops: SharedArrayBuffer, records: SharedArrayBuffer) {
    this.ops = new Pipe(ops);
    this.records = new Pipe(records);
  }

  /** A batch (its length first). `batch` may view the core's memory: it is
   * copied here at once, and nothing here may call into the core. */
  send(batch: Uint8Array): void {
    const started = performance.now();
    const head = new Uint8Array(ALIGN);
    new DataView(head.buffer).setUint32(0, batch.length, true);
    // While the ops pipe is full, the records' must not be: VU1's worker
    // could be waiting for room there.
    const drain = () => {
      this.check();
      this.drain();
    };
    this.ops.write(head, drain);
    this.ops.write(padTo(batch), drain);
    this.sent++;
    this.sendMs += performance.now() - started;
  }

  /** Every batch sent run: their records, in order (valid until the next
   * call: the core copies them at once). With `upto`, the first `upto`
   * batches run, nothing given: the next call without it gives their
   * records too. */
  wait(upto?: number): Uint8Array {
    const started = performance.now();
    for (;;) {
      const seen = this.records.signal();
      this.check();
      this.drain();
      const done = Atomics.load(this.records.h, DONE);
      if (upto !== undefined && ((done - upto) | 0) >= 0) {
        this.waitMs += performance.now() - started;
        return this.got.subarray(0, 0);
      }
      if (done === this.sent) {
        // Each batch's records are written before it counts as done.
        this.drain();
        break;
      }
      this.records.waitSignal(seen);
    }
    const out = this.got.subarray(0, this.len);
    this.len = 0;
    this.waitMs += performance.now() - started;
    return out;
  }

  /** VU1's worker's time running batches (ms). */
  busyMs(): number {
    return Atomics.load(this.records.h, BUSY);
  }

  private check(): void {
    if (Atomics.load(this.records.h, FAILED)) throw new Error("VU1's worker failed");
  }

  private drain(): void {
    for (;;) {
      const room = this.got.length - this.len;
      if (room < this.records.used()) {
        const bigger = new Uint8Array(Math.max(this.got.length * 2, this.len + this.records.used()));
        bigger.set(this.got.subarray(0, this.len));
        this.got = bigger;
      }
      const n = this.records.take(this.got.subarray(this.len));
      this.len += n;
      if (n === 0) return;
    }
  }
}

/** The GS worker's end of VU1's GIF data, when VU1's worker sends it there
 * directly (`serve`'s `gsData`): each batch's, numbered from 1, in order. */
export class Vu1Data {
  private readonly pipe: Pipe;
  /** Bytes taken from the pipe, not handed over yet: whole batches
   * (number, length, data padded) and the start of the next. */
  private buf = new Uint8Array(1 << 20);
  /** Where they start and end in `buf` (moved to its start only to make
   * room: VU1 may be megabytes ahead). */
  private from = 0;
  private len = 0;
  /** While `take` gathers batches: where the first it keeps starts (kept
   * when `drain` makes room, -1 otherwise). */
  private pin = -1;
  /** The last batch handed over (or dropped). */
  private last = 0;
  /** Time spent waiting for VU1's worker (ms), for diagnostics. */
  waitMs = 0;

  constructor(buffer: SharedArrayBuffer) {
    this.pipe = new Pipe(buffer);
  }

  /** Takes what is in the pipe, waiting for nothing (so that VU1's worker
   * never waits for room while this one waits for a frame). */
  drain(): void {
    for (;;) {
      const used = this.pipe.used();
      if (used === 0) return;
      if (this.buf.length - this.len < used) {
        const start = this.pin < 0 ? this.from : this.pin;
        const kept = this.len - start;
        // Moved at most once for as many bytes taken.
        const bigger =
          kept + used > this.buf.length / 2 ? new Uint8Array(Math.max(this.buf.length * 2, 2 * (kept + used))) : this.buf;
        bigger.set(this.buf.subarray(start, this.len));
        this.buf = bigger;
        this.from -= start;
        this.len = kept;
        if (this.pin >= 0) this.pin = 0;
      }
      this.len += this.pipe.take(this.buf.subarray(this.len));
    }
  }

  /** The data of batches `first` to `upto`, those before `first` dropped,
   * in parts (views of `buf`, not copied: megabytes a frame); waits for
   * them (VU1's worker sent them before the emulation worker could place
   * them). Valid until the next call: the core copies them at once. */
  take(first: number, upto: number): Uint8Array[] {
    // Where each batch kept starts, from `pin` (which `drain` keeps, and
    // moves only to `buf`'s start), and how long it is.
    const parts: { at: number; length: number }[] = [];
    while (this.last < upto) {
      const at = this.from;
      const held = this.len - at;
      const view = new DataView(this.buf.buffer, at);
      if (held >= 8 && held >= 8 + padded(view.getUint32(4, true))) {
        const n = view.getUint32(0, true);
        const length = view.getUint32(4, true);
        if (n >= first) {
          if (this.pin < 0) this.pin = at + 8;
          parts.push({ at: at + 8 - this.pin, length });
        }
        this.last = n;
        this.from = at + 8 + padded(length);
        continue;
      }
      const seen = this.pipe.signal();
      if (this.pipe.used() === 0) {
        const started = performance.now();
        this.pipe.waitSignal(seen);
        this.waitMs += performance.now() - started;
        continue;
      }
      this.drain();
    }
    const pin = this.pin;
    this.pin = -1;
    return parts.map((p) => this.buf.subarray(pin + p.at, pin + p.at + p.length));
  }
}

/** VU1's worker's end: runs batches as they come, forever (until one
 * fails: the emulation worker's wait throws then). With `gsData`, each
 * batch's GIF data goes to the GS worker through that pipe (see `Vu1Data`)
 * before its records go back. */
export function serve(
  ops: SharedArrayBuffer,
  records: SharedArrayBuffer,
  process: (batch: Uint8Array) => Uint8Array,
  gsData?: { pipe: SharedArrayBuffer; last: () => Uint8Array },
  /** Where `process`'s batch may be read to (its memory, saving a copy):
   * `room(length)`, then `run(length)` instead of `process`. */
  inPlace?: { room: (length: number) => Uint8Array; run: (length: number) => Uint8Array },
): never {
  const input = new Pipe(ops);
  const output = new Pipe(records);
  const toGs = gsData ? new Pipe(gsData.pipe) : null;
  const gsHead = new Uint8Array(8);
  let batches = 0;
  const head = new Uint8Array(ALIGN);
  let busy = 0;
  // The batch run (the core copies it).
  let room = new Uint8Array(1 << 17);
  try {
    for (;;) {
      input.read(head);
      const length = new DataView(head.buffer).getUint32(0, true);
      let out: Uint8Array;
      let started: number;
      if (inPlace) {
        input.read(inPlace.room(padded(length)));
        started = performance.now();
        out = inPlace.run(length);
      } else {
        if (room.length < padded(length)) room = new Uint8Array(2 * padded(length));
        input.read(room.subarray(0, padded(length)));
        started = performance.now();
        out = process(room.subarray(0, length));
      }
      if (toGs && gsData) {
        // A view of VU1's worker's memory: written before anything runs
        // there again.
        const data = gsData.last();
        batches++;
        new DataView(gsHead.buffer).setUint32(0, batches, true);
        new DataView(gsHead.buffer).setUint32(4, data.length, true);
        toGs.write(gsHead);
        toGs.write(padTo(data));
      }
      busy += performance.now() - started;
      Atomics.store(output.h, BUSY, Math.round(busy));
      output.write(out);
      Atomics.add(output.h, DONE, 1);
      output.bump();
    }
  } catch (e) {
    fail(records);
    throw e;
  }
}

/** VU1's worker could not go on. */
export function fail(records: SharedArrayBuffer): void {
  const output = new Pipe(records);
  Atomics.store(output.h, FAILED, 1);
  output.bump();
}
