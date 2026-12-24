// Audio worklet: plays the ring buffer filled by the emulator worker, and
// records the microphone into another for it.

import { Ring } from "./audio";

// Minimal declarations of the AudioWorkletGlobalScope.
declare class AudioWorkletProcessor {
  readonly port: MessagePort;
}
declare function registerProcessor(name: string, ctor: new (options: { processorOptions: unknown }) => unknown): void;

class RingPlayer extends AudioWorkletProcessor {
  private readonly ring: Ring;

  constructor(options: { processorOptions: unknown }) {
    super();
    this.ring = new Ring(options.processorOptions as SharedArrayBuffer);
  }

  process(_inputs: Float32Array[][], outputs: Float32Array[][]): boolean {
    const [left, right] = outputs[0] ?? [];
    if (left && right) this.ring.pull(left, right);
    return true;
  }
}

registerProcessor("ring-player", RingPlayer);

class RingRecorder extends AudioWorkletProcessor {
  private readonly ring: Ring;

  constructor(options: { processorOptions: unknown }) {
    super();
    this.ring = new Ring(options.processorOptions as SharedArrayBuffer);
  }

  /** Input 0: the first player's microphone, input 1: the second's. With
   * both, each is mixed to one channel (left, right); with the first
   * alone, its channels as they are (SingStar's own adapter: left and
   * right), one channel singing for both. */
  process(inputs: Float32Array[][]): boolean {
    const first = inputs[0] ?? [];
    const second = inputs[1] ?? [];
    const length = first[0]?.length ?? second[0]?.length ?? 0;
    if (!length) return true;
    const mono = (chs: Float32Array[]) => {
      if (chs.length < 2) return chs[0] ?? new Float32Array(length);
      const out = new Float32Array(length);
      for (const ch of chs) for (let i = 0; i < length; i++) out[i] = (out[i] ?? 0) + (ch[i] ?? 0) / chs.length;
      return out;
    };
    if (second.length) this.ring.write(mono(first), mono(second));
    else if (first[0]) this.ring.write(first[0], first[1] ?? first[0]);
    return true;
  }
}

registerProcessor("ring-recorder", RingRecorder);
