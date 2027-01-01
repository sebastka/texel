// Discs from the player's computer: choosing their files (a CUE sheet with
// its BIN files, a single ISO/BIN/IMG, a PlayStation program (EXE), or a
// compressed image: CHD, PBP, zip; an SBI file with them for LibCrypt), checking them, identifying the
// disc (its SYSTEM.CNF, read by the PlayStation's module in a worker:
// reading a file synchronously is a worker's privilege) and hashing it: the
// key of its save states, and what a room's members compare to know they
// chose the same disc. The files stay on the computer.

import { api, type DiscConsole } from "./api";
import type { ArchiveContents, DiscInfo, DiscReply, DiscRequest } from "./disc-worker";
import * as store from "./local-store";
import { type LocalDisc, sha256 } from "./local-store";
import type { LocalArchive } from "./protocol";
import { checkUpdated } from "./updated";

export type { DiscInfo } from "./disc-worker";

/** A disc's files, ready for the emulator: the CUE sheet (or none) and
 * its data files, named as the sheet names them, with their sizes. A
 * compressed image: its one file, its tracks' names and sizes. */
export interface DiscFiles {
  cue: string | null;
  names: string[];
  sizes: number[];
  files: File[];
  /** Chromium: the files' handles. */
  handles?: FileSystemFileHandle[];
  /** A compressed image: which kind, which of its discs, its zipped
   * tracks' seek indexes, and its tracks' hash. */
  archive?: { kind: LocalArchive["kind"]; disc: number; discs: number; indexes: [number, Uint8Array][]; hash: string };
  sbi?: Uint8Array | null;
  /** Identified already (compressed images are, when opened). */
  info?: DiscInfo;
}

/** How far a long step went (a zip's first opening), from 0 to 1. */
export type Progress = (done: number) => void;

/** Bytes hashed at each end of each file. */
const HASHED = 1 << 20;

const IMAGE = /\.(bin|iso|img|exe)$/i;
const ARCHIVE = /\.(chd|pbp|zip)$/i;
const UNREAD = /\.(7z|rar|ecm|cso|gz|xz|zst|ape|mds|mdf|nrg|ccd)$/i;
const ACCEPT = [".cue", ".bin", ".iso", ".img", ".chd", ".pbp", ".zip", ".exe", ".sbi"];

interface PickerWindow {
  showOpenFilePicker?: (options: object) => Promise<FileSystemFileHandle[]>;
}

/** The files the player chooses (with their handles where the browser
 * gives them); null when they cancel. */
export async function chooseFiles(): Promise<{ files: File[]; handles?: FileSystemFileHandle[] } | null> {
  const picker = (window as PickerWindow).showOpenFilePicker;
  if (picker) {
    try {
      const handles = await picker({
        multiple: true,
        types: [{ description: "Disc images", accept: { "application/octet-stream": ACCEPT } }],
        excludeAcceptAllOption: false,
      });
      return { files: await Promise.all(handles.map((h) => h.getFile())), handles };
    } catch (e) {
      if (e instanceof DOMException && e.name === "AbortError") return null;
      throw e;
    }
  }
  return new Promise((resolve) => {
    const input = document.createElement("input");
    input.type = "file";
    input.multiple = true;
    input.accept = ACCEPT.join(",");
    input.onchange = () => resolve(input.files?.length ? { files: [...input.files] } : null);
    input.oncancel = () => resolve(null);
    input.click();
  });
}

/** The files a CUE sheet names. */
function cueFiles(text: string): string[] {
  return [...text.matchAll(/^\s*FILE\s+(?:"([^"]+)"|(\S+))/gim)].map((m) => m[1] ?? m[2] ?? "");
}

const base = (name: string) => name.split(/[\\/]/).pop() ?? name;

/** Runs the disc worker on `req`. */
function discWorker(req: DiscRequest, progress?: Progress): Promise<{ info: DiscInfo; archive?: ArchiveContents }> {
  const worker = new Worker(new URL("./disc-worker.ts", import.meta.url), { type: "module" });
  return new Promise<{ info: DiscInfo; archive?: ArchiveContents }>((resolve, reject) => {
    worker.onmessage = (e: MessageEvent<DiscReply>) => {
      const r = e.data;
      if ("progress" in r) progress?.(r.progress);
      else if ("info" in r) resolve(r);
      else reject(new Error(r.error));
    };
    worker.onerror = (e) => {
      void checkUpdated();
      reject(new Error(e.message || "the disc could not be read"));
    };
    worker.postMessage(req);
  }).finally(() => worker.terminate());
}

/** A compressed image's disc `disc`, opened (identified, hashed, its
 * zipped tracks indexed: `indexes`, kept from before, spare that). */
export async function openArchive(
  file: File,
  handle: FileSystemFileHandle | undefined,
  disc: number,
  indexes: [number, Uint8Array][],
  progress?: Progress,
): Promise<DiscFiles> {
  const kind = file.name.match(ARCHIVE)?.[1]?.toLowerCase() as LocalArchive["kind"];
  const { info, archive } = await discWorker({ archive: { kind, disc }, file, indexes }, progress);
  if (!archive) throw new Error(`${file.name} could not be opened`);
  return {
    cue: archive.cue,
    names: archive.names,
    sizes: archive.sizes,
    files: [file],
    handles: handle ? [handle] : undefined,
    archive: { kind, disc, discs: archive.discs, indexes: archive.indexes, hash: archive.hash },
    sbi: archive.sbi,
    info,
  };
}

/** The disc among the files chosen, or why there is none. */
export async function assemble(chosen: File[], handles?: FileSystemFileHandle[], progress?: Progress): Promise<DiscFiles> {
  const unread = chosen.find((f) => UNREAD.test(f.name));
  if (unread) {
    throw new Error(`${unread.name}: Texel reads CUE/BIN, ISO, CHD, PBP, zip and PlayStation EXE files. Convert it to one of those (CHD keeps it small).`);
  }
  const handleOf = (f: File) => handles?.[chosen.indexOf(f)];
  const archives = chosen.filter((f) => ARCHIVE.test(f.name));
  if (archives.length > 1) throw new Error("Choose one disc at a time: one CHD, PBP or zip file.");
  if (archives.length === 1) return openArchive(archives[0]!, handleOf(archives[0]!), 0, [], progress);
  const sbiFile = chosen.find((f) => /\.sbi$/i.test(f.name));
  const sbi = sbiFile ? new Uint8Array(await sbiFile.arrayBuffer()) : null;
  const cues = chosen.filter((f) => /\.cue$/i.test(f.name));
  if (cues.length > 1) throw new Error("Choose one disc at a time: one CUE sheet with its BIN files.");
  if (cues.length === 1) {
    const cue = await cues[0]!.text();
    const named = cueFiles(cue);
    if (!named.length) throw new Error(`${cues[0]!.name} names no file.`);
    const files: File[] = [];
    const missing: string[] = [];
    for (const name of named) {
      const f = chosen.find((c) => c.name.toLowerCase() === base(name).toLowerCase());
      if (f) files.push(f);
      else missing.push(base(name));
    }
    if (missing.length) throw new Error(`Choose the files the CUE sheet names too: ${missing.join(", ")}.`);
    const hs = files.map(handleOf);
    return {
      cue,
      names: named,
      sizes: files.map((f) => f.size),
      files,
      handles: hs.every((h) => h) ? (hs as FileSystemFileHandle[]) : undefined,
      sbi,
    };
  }
  const images = chosen.filter((f) => IMAGE.test(f.name));
  if (images.length !== 1) {
    throw new Error(
      images.length
        ? "Several images without their CUE sheet: choose the CUE sheet with them."
        : "Choose a CUE sheet with its BIN files, an ISO, a CHD, PBP or zip file, or a PlayStation program (EXE).",
    );
  }
  const image = images[0]!;
  const h = handleOf(image);
  return { cue: null, names: [image.name], sizes: [image.size], files: [image], handles: h ? [h] : undefined, sbi };
}

/** The disc's hash: its files' sizes, and the start and end of each (a
 * compressed image's tracks', worked out as it was opened). */
export async function hashDisc(d: DiscFiles): Promise<string> {
  if (d.archive) return d.archive.hash;
  const parts: BufferSource[] = [];
  for (const f of d.files) {
    parts.push(new TextEncoder().encode(`${f.size};`));
    parts.push(await f.slice(0, HASHED).arrayBuffer());
    if (f.size > HASHED) parts.push(await f.slice(Math.max(HASHED, f.size - HASHED)).arrayBuffer());
  }
  return sha256(...parts);
}

/** Reads the disc's SYSTEM.CNF, volume and build in a worker. */
export async function identify(d: DiscFiles): Promise<DiscInfo> {
  return d.info ?? (await discWorker({ cue: d.cue, names: d.names, files: d.files })).info;
}

/** A new disc's record, from its files (its zipped tracks' indexes kept
 * apart). */
export async function describe(d: DiscFiles): Promise<LocalDisc> {
  const [info, hash] = await Promise.all([identify(d), hashDisc(d)]);
  const console: DiscConsole = info.ps2 ? "ps2" : "ps1";
  const named = info.serial ? await api.catalog(console, info.serial).catch(() => null) : null;
  const file = d.archive ? d.files[0]!.name : (d.names[0] ?? "");
  const fileTitle = base(file)
    .replace(/\.[^.]+$/, "")
    .replace(/\s*\(Track \d+\)$/i, "");
  const discNote = d.archive && d.archive.discs > 1 ? ` (Disc ${d.archive.disc + 1})` : "";
  if (d.archive?.indexes.length) await store.put("indexes", { hash, indexes: d.archive.indexes });
  // LibCrypt's data, when not chosen with it: Redump's, by its serial.
  const sbi = d.sbi ?? (console === "ps1" && info.serial ? await api.catalogSbi(info.serial) : null);
  return {
    hash,
    console,
    title: (named?.title ?? (fileTitle || info.volumeId || "Disc")) + discNote,
    serial: info.serial,
    volumeId: info.volumeId,
    size: d.sizes.reduce((n, s) => n + s, 0),
    names: d.names,
    sizes: d.sizes,
    cue: d.cue,
    archive: d.archive && { kind: d.archive.kind, disc: d.archive.disc, file: d.files[0]!.name, fileSize: d.files[0]!.size },
    build: info.build,
    sbi,
    handles: d.handles,
    addedAt: Date.now(),
    playedAt: null,
  };
}

/** The indexes kept for a zipped disc. */
async function indexesOf(hash: string): Promise<[number, Uint8Array][]> {
  return (await store.get("indexes", hash).catch(() => undefined))?.indexes ?? [];
}

/** The disc's files as chosen again (or from its handles), checked: null
 * when they are not that disc. */
async function check(
  disc: LocalDisc,
  chosen: File[],
  handles: FileSystemFileHandle[] | undefined,
  progress?: Progress,
): Promise<DiscFiles | null> {
  let d: DiscFiles;
  if (disc.archive) {
    const file = chosen.find((f) => ARCHIVE.test(f.name));
    if (!file) return null;
    d = await openArchive(file, handles?.[chosen.indexOf(file)], disc.archive.disc, await indexesOf(disc.hash), progress);
  } else {
    d = await assemble(chosen, handles, progress);
  }
  if ((await hashDisc(d)) !== disc.hash) return null;
  // Indexes built again (another copy of the same tracks): kept.
  if (d.archive?.indexes.length) await store.put("indexes", { hash: disc.hash, indexes: d.archive.indexes }).catch(() => undefined);
  d.sbi ??= disc.sbi ?? null;
  return d;
}

/** The files of a disc chosen before: from its handles (the browser asks
 * for permission again: call it on a click), else chosen again; checked
 * to be that disc. Null when the player cancels. */
export async function reopen(disc: LocalDisc, progress?: Progress): Promise<DiscFiles | null> {
  if (disc.handles?.length) {
    try {
      const files: File[] = [];
      for (const h of disc.handles) {
        const handle = h as FileSystemFileHandle & {
          queryPermission?: (o: object) => Promise<PermissionState>;
          requestPermission?: (o: object) => Promise<PermissionState>;
        };
        let state = (await handle.queryPermission?.({ mode: "read" })) ?? "granted";
        if (state !== "granted") state = (await handle.requestPermission?.({ mode: "read" })) ?? "denied";
        if (state !== "granted") throw new Error("not allowed");
        files.push(await h.getFile());
      }
      const d: DiscFiles | null = disc.archive
        ? await check(disc, files, disc.handles, progress)
        : { cue: disc.cue, names: disc.names, sizes: files.map((f) => f.size), files, handles: disc.handles, sbi: disc.sbi ?? null };
      if (d && (await hashDisc(d)) === disc.hash) return d;
    } catch {
      // Moved, changed or not allowed: chosen again below.
    }
  }
  const chosen = await chooseFiles();
  if (!chosen) return null;
  const d = await check(disc, chosen.files, chosen.handles, progress);
  if (!d) throw new Error(`These files are not "${disc.title}" (another disc, or another copy of it: its files differ).`);
  return d;
}

/** A disc's files chosen for a room's disc (`identity`), checked. */
export async function chooseFor(identity: { hash: string; title: string | null }, progress?: Progress): Promise<DiscFiles | null> {
  const chosen = await chooseFiles();
  if (!chosen) return null;
  let d = await assemble(chosen.files, chosen.handles, progress);
  // Another disc of the same file (a PBP or zip holding several).
  for (let k = 1; d.archive && (await hashDisc(d)) !== identity.hash && k < d.archive.discs; k++) {
    d = await openArchive(d.files[0]!, d.handles?.[0], k, [], progress);
  }
  if ((await hashDisc(d)) === identity.hash) {
    const info = await identify(d);
    if (!d.sbi && !info.ps2 && info.serial) d.sbi = await api.catalogSbi(info.serial);
  } else {
    throw new Error(
      `These files are not the room's disc${identity.title ? ` ("${identity.title}")` : ""}: everyone needs the same copy ` +
        "(the same tracks: a zip or CHD of the same CUE/BIN files will do).",
    );
  }
  return d;
}

/** A size, for people: "4.4 GB". */
export function sizeText(bytes: number): string {
  if (bytes >= 1e9) return `${(bytes / 1e9).toFixed(1)} GB`;
  return `${Math.round(bytes / 1e6)} MB`;
}
