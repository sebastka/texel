// Compiles what the PS2's compiler makes of the EE's code that runs most, and
// has the browser optimise it, off the emulation's worker. Browsers compile a
// function when it is first called, on the thread that calls it, and optimise
// it once it ran much; workers share a module's code. So: each function is
// run here, for nothing (`compile::group` in texel-ps2), then the module goes
// back.

export interface ToWarm {
  number: number;
  module: Uint8Array;
}

/** `null`: it did not compile. */
export interface Warmed {
  number: number;
  module: WebAssembly.Module | null;
}

/** `WARM_UP` in texel-ps2: the functions only turn, `turns` times. */
const WARM_UP = 0xff00;

/** Turns that have a function optimised, with a margin: V8 counts 13 million,
 * a turn as its code's length; Firefox some 1,000 for each of its bytes, and
 * at most 127 off a turn. */
const turns = (bytes: number) => Math.max(150_000, 10 * bytes);

const scope = self as unknown as DedicatedWorkerGlobalScope;
const env = {
  memory: new WebAssembly.Memory({ initial: 1 }),
  table: new WebAssembly.Table({ initial: 1, element: "anyfunc" }),
};

scope.onmessage = async (e: MessageEvent<ToWarm>) => {
  const { number, module: bytes } = e.data;
  let module: WebAssembly.Module | null = null;
  try {
    module = await WebAssembly.compile(bytes as BufferSource);
    const { exports } = new WebAssembly.Instance(module, { env });
    for (const f of Object.values(exports)) (f as (...a: number[]) => number)(turns(bytes.length), 0, 0, WARM_UP);
  } catch (err) {
    console.warn("Warming up a module failed:", err);
  }
  scope.postMessage({ number, module } satisfies Warmed);
};
