// Whole discs kept on this computer, for players who asked for it (the
// player's "Download disc"): in the browser's private storage for the site
// (OPFS), a folder per game, within it one per version of its files, the
// disc cut in segments. `disc-keeper.ts` downloads them; `disc-reader.ts`
// reads them while the game runs.

import type { DiscFile } from "./protocol";

/** The disc's files are read by blocks (the core's chunks: `CHUNK` in
 * texel-web-disc; `BLOCK` in the server's api.rs). */
export const BLOCK = 2352 * 112;
/** Blocks in a segment (34 MB): what an interrupted download loses at most. */
export const SEGMENT = 128;

const FOLDER = "discs";

/** Each file's first block in the disc's segments, and the disc's blocks. */
export function layout(files: DiscFile[]): { first: number[]; blocks: number } {
  const first: number[] = [];
  let blocks = 0;
  for (const f of files) {
    first.push(blocks);
    blocks += Math.ceil(f.size / BLOCK);
  }
  return { first, blocks };
}

/** Blocks in segment `n` of a disc of `blocks`. */
export function segmentBlocks(n: number, blocks: number): number {
  return Math.min(SEGMENT, blocks - n * SEGMENT);
}

/** The segment, once whole: its last byte is written after all the others
 * are on the disk. */
export async function wholeSegment(folder: FileSystemDirectoryHandle, n: number, blocks: number): Promise<File | null> {
  try {
    const file = await (await folder.getFileHandle(String(n))).getFile();
    return file.size === segmentBlocks(n, blocks) * BLOCK + 1 ? file : null;
  } catch {
    return null;
  }
}

/** The folder of a game's disc, in this version; null when it is not kept
 * (or, with `create`, throws when it cannot be). Other versions go. */
export async function discFolder(gameId: string, files: DiscFile[], create: boolean): Promise<FileSystemDirectoryHandle | null> {
  try {
    const all = await (await navigator.storage.getDirectory()).getDirectoryHandle(FOLDER, { create });
    const game = await all.getDirectoryHandle(gameId, { create });
    const text = new TextEncoder().encode(files.map((f) => f.version ?? "").join("\n"));
    const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", text));
    const hash = Array.from(digest.subarray(0, 8), (b) => b.toString(16).padStart(2, "0")).join("");
    // The game was kept: so is the version it has now.
    const folder = await game.getDirectoryHandle(hash, { create: true });
    for await (const name of game.keys()) if (name !== hash) await game.removeEntry(name, { recursive: true }).catch(() => undefined);
    return folder;
  } catch (e) {
    if (create) throw e;
    return null;
  }
}

/** Removes what is kept of a game's disc, or of all of them. */
export async function removeDiscs(gameId?: string) {
  const top = await navigator.storage.getDirectory();
  const remove = async () => {
    if (gameId === undefined) await top.removeEntry(FOLDER, { recursive: true });
    else await (await top.getDirectoryHandle(FOLDER)).removeEntry(gameId, { recursive: true });
  };
  // A segment being written stays locked a moment after its worker ends.
  for (let tries = 0; ; tries++) {
    try {
      return await remove();
    } catch (e) {
      if (e instanceof DOMException && e.name === "NotFoundError") return;
      if (tries === 10) throw e;
      await new Promise((r) => setTimeout(r, 200));
    }
  }
}

/** What is kept of a game's disc. */
export interface KeptDisc {
  gameId: string;
  bytes: number;
  /** When its last part was written (milliseconds since 1970). */
  at: number;
}

/** The games kept, the largest first. */
export async function keptDiscs(): Promise<KeptDisc[]> {
  const discs: KeptDisc[] = [];
  const walk = async (dir: FileSystemDirectoryHandle, disc: KeptDisc) => {
    for await (const entry of dir.values()) {
      if (entry.kind === "directory") await walk(entry as FileSystemDirectoryHandle, disc);
      else {
        const file = await (entry as FileSystemFileHandle).getFile();
        disc.bytes += file.size;
        disc.at = Math.max(disc.at, file.lastModified);
      }
    }
  };
  try {
    const all = await (await navigator.storage.getDirectory()).getDirectoryHandle(FOLDER);
    for await (const [gameId, dir] of all.entries()) {
      const disc = { gameId, bytes: 0, at: 0 };
      discs.push(disc);
      // (One being removed in another tab: what was seen of it.)
      await walk(dir as FileSystemDirectoryHandle, disc).catch(() => undefined);
    }
  } catch {
    // None, or no such storage here (private windows).
  }
  return discs.sort((a, b) => b.bytes - a.bytes);
}
