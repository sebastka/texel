// Identifies a disc from the player's computer (see local-disc.ts): the
// PlayStation's module reads its SYSTEM.CNF and volume, through files read
// synchronously (FileReaderSync: workers only).

import init, { discInfo } from "./wasm/texel_web.js";

interface Request {
  cue: string | null;
  names: string[];
  files: File[];
}

const scope = self as unknown as DedicatedWorkerGlobalScope;

scope.onmessage = async (e: MessageEvent<Request>) => {
  const { cue, names, files } = e.data;
  try {
    await init();
    const reader = new FileReaderSync();
    const read = (file: number, offset: number, length: number) =>
      new Uint8Array(reader.readAsArrayBuffer(files[file]!.slice(offset, offset + length)));
    const info = JSON.parse(
      discInfo(
        cue ?? undefined,
        names,
        Float64Array.from(files.map((f) => f.size)),
        read,
      ),
    ) as unknown;
    scope.postMessage({ info });
  } catch (err) {
    scope.postMessage({ error: `not a PlayStation disc that can be read: ${String(err)}` });
  }
};
