// Identifies a disc from the player's computer (see local-disc.ts): the
// PlayStation's module reads its SYSTEM.CNF and volume, through files read
// synchronously (FileReaderSync: workers only). A compressed image (CHD,
// PBP, zip) is opened by the files module first: its tracks are what is
// identified and hashed (the same hash as the same tracks unpacked), a
// zip's deflated tracks indexed once (seconds per GB, the progress posted).

import init, { discInfo } from "./wasm/texel_web.js";
import { sha256 } from "./local-store";
import type { LocalArchive } from "./protocol";

/** Plain files (a CUE sheet with its BIN files, an ISO); or a compressed
 * image's file, one of its discs, and the indexes kept from before. */
export type DiscRequest =
  | { cue: string | null; names: string[]; files: File[] }
  | { archive: { kind: LocalArchive["kind"]; disc: number }; file: File; indexes: [number, Uint8Array][] };

export interface DiscInfo {
  volumeId: string;
  boot: string;
  serial: string | null;
  ps2: boolean;
  build: string | null;
}

/** What a compressed image holds, for the disc asked. */
export interface ArchiveContents {
  names: string[];
  sizes: number[];
  cue: string | null;
  sbi: Uint8Array | null;
  discs: number;
  /** Its tracks' hash (as `hashDisc` hashes files). */
  hash: string;
  /** Its zipped tracks' indexes, those given and those built. */
  indexes: [number, Uint8Array][];
}

export type DiscReply = { progress: number } | { info: DiscInfo; archive?: ArchiveContents } | { error: string };

/** Bytes hashed at each end of each file (as local-disc.ts). */
const HASHED = 1 << 20;

const scope = self as unknown as DedicatedWorkerGlobalScope;

scope.onmessage = async (e: MessageEvent<DiscRequest>) => {
  const req = e.data;
  try {
    await init();
    const reader = new FileReaderSync();
    let cue: string | null;
    let names: string[];
    let sizes: number[];
    let read: (file: number, offset: number, length: number) => Uint8Array;
    let archive: ArchiveContents | undefined;
    if ("archive" in req) {
      const files = await import("./wasm/texel_web_files.js");
      await files.default();
      const file = req.file;
      const readFile = (offset: number, length: number) => new Uint8Array(reader.readAsArrayBuffer(file.slice(offset, offset + length)));
      const opened = files.DiscArchive.open(req.archive.kind, file.size, readFile, req.archive.disc);
      const indexes = new Map(req.indexes);
      for (const [track, bytes] of indexes) {
        try {
          opened.setIndex(track, bytes);
        } catch {
          // Another file's (or damaged): built again below.
          indexes.delete(track);
        }
      }
      const missing = [...opened.needsIndex()];
      for (const [k, track] of missing.entries()) {
        const bytes = opened.buildIndex(track, (done: number, total: number) =>
          scope.postMessage({ progress: (k + done / total) / missing.length } satisfies DiscReply),
        );
        indexes.set(track, bytes);
      }
      cue = opened.cue ?? null;
      names = opened.names;
      sizes = [...opened.sizes];
      read = (track, offset, length) => opened.read(track, offset, length);
      const parts: BufferSource[] = [];
      sizes.forEach((size, track) => {
        parts.push(new TextEncoder().encode(`${size};`));
        parts.push(read(track, 0, Math.min(HASHED, size)) as Uint8Array<ArrayBuffer>);
        if (size > HASHED) {
          const from = Math.max(HASHED, size - HASHED);
          parts.push(read(track, from, size - from) as Uint8Array<ArrayBuffer>);
        }
      });
      archive = {
        names,
        sizes,
        cue,
        sbi: opened.sbi ?? null,
        discs: opened.discs,
        hash: await sha256(...parts),
        indexes: [...indexes],
      };
    } else {
      ({ cue, names } = req);
      const files = req.files;
      sizes = files.map((f) => f.size);
      read = (file, offset, length) => new Uint8Array(reader.readAsArrayBuffer(files[file]!.slice(offset, offset + length)));
    }
    const info = JSON.parse(discInfo(cue ?? undefined, names, Float64Array.from(sizes), read)) as DiscInfo;
    scope.postMessage({ info, archive } satisfies DiscReply);
  } catch (err) {
    const why = err instanceof Error ? err.message : String(err);
    scope.postMessage({ error: `not a PlayStation disc that can be read: ${why}` } satisfies DiscReply);
  }
};
