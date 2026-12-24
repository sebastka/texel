// A lock-free single-producer/single-consumer ring of stereo float samples
// in a SharedArrayBuffer: the worker writes, the audio worklet reads.

/** Stereo frames in the ring (~0.37 s at 44.1 kHz). */
export const RING_FRAMES = 16384;
const HEADER_BYTES = 8; // read and write indices (Int32), in frames

export function createRing(): SharedArrayBuffer {
  return new SharedArrayBuffer(HEADER_BYTES + RING_FRAMES * 2 * 4);
}

export class Ring {
  private readonly idx: Int32Array;
  private readonly data: Float32Array;

  constructor(buffer: SharedArrayBuffer) {
    this.idx = new Int32Array(buffer, 0, 2);
    this.data = new Float32Array(buffer, HEADER_BYTES, RING_FRAMES * 2);
  }

  /** Frames waiting to be played. */
  available(): number {
    const read = Atomics.load(this.idx, 0);
    const write = Atomics.load(this.idx, 1);
    return (write - read + RING_FRAMES) % RING_FRAMES;
  }

  /** Writes interleaved i16 stereo samples; drops what does not fit. */
  push(samples: Int16Array): void {
    let write = Atomics.load(this.idx, 1);
    const free = RING_FRAMES - 1 - this.available();
    const frames = Math.min(samples.length >> 1, free);
    for (let i = 0; i < frames; i++) {
      this.data[write * 2] = (samples[i * 2] ?? 0) / 32768;
      this.data[write * 2 + 1] = (samples[i * 2 + 1] ?? 0) / 32768;
      write = (write + 1) % RING_FRAMES;
    }
    Atomics.store(this.idx, 1, write);
  }

  /** Writes two channels of float samples (the microphones' ring: the
   * worklet writes, the worker reads); drops what does not fit. */
  write(left: Float32Array, right: Float32Array): void {
    let write = Atomics.load(this.idx, 1);
    const free = RING_FRAMES - 1 - this.available();
    const frames = Math.min(left.length, free);
    for (let i = 0; i < frames; i++) {
      this.data[write * 2] = left[i] ?? 0;
      this.data[write * 2 + 1] = right[i] ?? 0;
      write = (write + 1) % RING_FRAMES;
    }
    Atomics.store(this.idx, 1, write);
  }

  /** Takes all the frames waiting, as interleaved i16 stereo samples. */
  drain(): Int16Array {
    let read = Atomics.load(this.idx, 0);
    const frames = this.available();
    const out = new Int16Array(frames * 2);
    for (let i = 0; i < frames * 2; i += 2) {
      out[i] = Math.max(-32768, Math.min(32767, Math.round((this.data[read * 2] ?? 0) * 32768)));
      out[i + 1] = Math.max(-32768, Math.min(32767, Math.round((this.data[read * 2 + 1] ?? 0) * 32768)));
      read = (read + 1) % RING_FRAMES;
    }
    Atomics.store(this.idx, 0, read);
    return out;
  }

  /** Reads into two channels; pads with silence on underrun. */
  pull(left: Float32Array, right: Float32Array): void {
    let read = Atomics.load(this.idx, 0);
    const frames = Math.min(left.length, this.available());
    for (let i = 0; i < frames; i++) {
      left[i] = this.data[read * 2] ?? 0;
      right[i] = this.data[read * 2 + 1] ?? 0;
      read = (read + 1) % RING_FRAMES;
    }
    left.fill(0, frames);
    right.fill(0, frames);
    Atomics.store(this.idx, 0, read);
  }
}

/** Interleaved i16 stereo from one rate to a lower one (linear
 * interpolation), queued: netplay sends the microphones at 16 kHz, a
 * fixed number of frames each video frame. */
export class Downsampler {
  private readonly queue: number[] = [];
  /** Where the next output frame falls in the input, from the last frame
   * kept (`prev`). */
  private at = 0;
  private prev: [number, number] = [0, 0];

  constructor(
    private readonly from: number,
    private readonly to: number,
    /** Output frames kept at most: older ones are dropped (latency). */
    private readonly most: number,
  ) {}

  push(samples: Int16Array): void {
    const step = this.from / this.to;
    for (let i = 0; i + 1 < samples.length; i += 2) {
      const next: [number, number] = [samples[i]!, samples[i + 1]!];
      // Output frames between the previous input frame and this one.
      while (this.at < 1) {
        this.queue.push(
          Math.round(this.prev[0] + (next[0] - this.prev[0]) * this.at),
          Math.round(this.prev[1] + (next[1] - this.prev[1]) * this.at),
        );
        this.at += step;
      }
      this.at -= 1;
      this.prev = next;
    }
    const extra = this.queue.length / 2 - this.most;
    if (extra > 0) this.queue.splice(0, extra * 2);
  }

  /** `frames` output frames, silence where there are none yet. */
  take(frames: number): Int16Array {
    const out = new Int16Array(frames * 2);
    const n = Math.min(frames * 2, this.queue.length);
    for (let i = 0; i < n; i++) out[i] = this.queue[i]!;
    this.queue.splice(0, n);
    return out;
  }
}
