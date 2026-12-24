// Discs from the player's computer: choosing their files (a CUE sheet with
// its BIN files, or a single ISO/BIN/IMG), checking them, identifying the
// disc (its SYSTEM.CNF, read by the PlayStation's module in a worker: reading
// a file synchronously is a worker's privilege) and hashing it: the key of
// its save states, and what a room's members compare to know they chose
// the same disc. The files stay on the computer.

import { api, type Console } from "./api";
import { type LocalDisc, sha256 } from "./local-store";

/** A disc's files, ready for the emulator: the CUE sheet (or none) and
 * its data files, named as the sheet names them. */
export interface DiscFiles {
  cue: string | null;
  names: string[];
  files: File[];
  /** Chromium: the data files' handles. */
  handles?: FileSystemFileHandle[];
}

/** What the disc worker answers. */
export interface DiscInfo {
  volumeId: string;
  boot: string;
  serial: string | null;
  ps2: boolean;
}

/** Bytes hashed at each end of each file. */
const HASHED = 1 << 20;

const IMAGE = /\.(bin|iso|img)$/i;
const LATER = /\.(chd|pbp|zip|7z|rar|ecm|cso|gz)$/i;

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
        types: [{ description: "Disc images", accept: { "application/octet-stream": [".cue", ".bin", ".iso", ".img"] } }],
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
    input.accept = ".cue,.bin,.iso,.img";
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

/** The disc among the files chosen, or why there is none. */
export async function assemble(chosen: File[], handles?: FileSystemFileHandle[]): Promise<DiscFiles> {
  const later = chosen.find((f) => LATER.test(f.name));
  if (later) {
    throw new Error(
      `${later.name}: compressed images (CHD, PBP, zip…) are read by the server's library, not in the browser yet. ` +
        "Choose a CUE sheet with its BIN files, or an ISO.",
    );
  }
  const handleOf = (f: File) => handles?.[chosen.indexOf(f)];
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
    return { cue, names: named, files, handles: hs.every((h) => h) ? (hs as FileSystemFileHandle[]) : undefined };
  }
  const images = chosen.filter((f) => IMAGE.test(f.name));
  if (images.length !== 1) {
    throw new Error(
      images.length ? "Several images without their CUE sheet: choose the CUE sheet with them." : "Choose a CUE sheet with its BIN files, or an ISO.",
    );
  }
  const image = images[0]!;
  const h = handleOf(image);
  return { cue: null, names: [image.name], files: [image], handles: h ? [h] : undefined };
}

/** The disc's hash: its files' sizes, and the start and end of each. */
export async function hashDisc(d: DiscFiles): Promise<string> {
  const parts: BufferSource[] = [];
  for (const f of d.files) {
    parts.push(new TextEncoder().encode(`${f.size};`));
    parts.push(await f.slice(0, HASHED).arrayBuffer());
    if (f.size > HASHED) parts.push(await f.slice(Math.max(HASHED, f.size - HASHED)).arrayBuffer());
  }
  return sha256(...parts);
}

/** Reads the disc's SYSTEM.CNF and volume in a worker. */
export function identify(d: DiscFiles): Promise<DiscInfo> {
  const worker = new Worker(new URL("./disc-worker.ts", import.meta.url), { type: "module" });
  return new Promise<DiscInfo>((resolve, reject) => {
    worker.onmessage = (e: MessageEvent<{ info?: DiscInfo; error?: string }>) => {
      if (e.data.info) resolve(e.data.info);
      else reject(new Error(e.data.error ?? "the disc could not be read"));
    };
    worker.onerror = (e) => reject(new Error(e.message || "the disc could not be read"));
    worker.postMessage({ cue: d.cue, names: d.names, files: d.files });
  }).finally(() => worker.terminate());
}

/** A new disc's record, from its files. */
export async function describe(d: DiscFiles): Promise<LocalDisc> {
  const [info, hash] = await Promise.all([identify(d), hashDisc(d)]);
  const console: Console = info.ps2 ? "ps2" : "ps1";
  const named = info.serial ? await api.catalog(console, info.serial).catch(() => null) : null;
  const fileTitle = base(d.names[0] ?? "").replace(/\.[^.]+$/, "").replace(/\s*\(Track \d+\)$/i, "");
  return {
    hash,
    console,
    title: named?.title ?? (fileTitle || info.volumeId || "Disc"),
    serial: info.serial,
    volumeId: info.volumeId,
    size: d.files.reduce((n, f) => n + f.size, 0),
    names: d.names,
    cue: d.cue,
    handles: d.handles,
    addedAt: Date.now(),
    playedAt: null,
  };
}

/** The files of a disc chosen before: from its handles (the browser asks
 * for permission again: call it on a click), else chosen again; checked
 * to be that disc. Null when the player cancels. */
export async function reopen(disc: LocalDisc): Promise<DiscFiles | null> {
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
      const d: DiscFiles = { cue: disc.cue, names: disc.names, files, handles: disc.handles };
      if ((await hashDisc(d)) === disc.hash) return d;
    } catch {
      // Moved, changed or not allowed: chosen again below.
    }
  }
  const chosen = await chooseFiles();
  if (!chosen) return null;
  const d = await assemble(chosen.files, chosen.handles);
  if ((await hashDisc(d)) !== disc.hash) {
    throw new Error(`These files are not "${disc.title}" (another disc, or another copy of it: its files differ).`);
  }
  return d;
}

/** A disc's files chosen for a room's disc (`identity`), checked. */
export async function chooseFor(identity: { hash: string; title: string | null }): Promise<DiscFiles | null> {
  const chosen = await chooseFiles();
  if (!chosen) return null;
  const d = await assemble(chosen.files, chosen.handles);
  if ((await hashDisc(d)) !== identity.hash) {
    throw new Error(
      `These files are not the room's disc${identity.title ? ` ("${identity.title}")` : ""}: everyone needs the same copy (the same files).`,
    );
  }
  return d;
}

/** A size, for people: "4.4 GB". */
export function sizeText(bytes: number): string {
  if (bytes >= 1e9) return `${(bytes / 1e9).toFixed(1)} GB`;
  return `${Math.round(bytes / 1e6)} MB`;
}
