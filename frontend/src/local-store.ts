// What a player keeps in this browser (IndexedDB), for discs from their own
// computer: the discs chosen (their identity, and in Chromium the files'
// handles, to open them again), BIOS files of their own, memory cards and
// save states. Nothing of it goes to the server.

import type { CartridgeConsole, DiscConsole } from "./api";
import type { LocalArchive } from "./protocol";

/** A disc chosen on this computer: its identity (see local-disc.ts). */
export interface LocalDisc {
  /** SHA-256 of its size and of the start and end of its files (hex). */
  hash: string;
  console: DiscConsole;
  /** Redump's title when the server knows the serial, else the volume's
   * name or the file's. */
  title: string;
  serial: string | null;
  volumeId: string;
  /** All its files' bytes. */
  size: number;
  /** Its files as the CUE sheet names them (a compressed image's tracks,
   * as the files module presents them). */
  names: string[];
  /** Their sizes (a compressed image's tracks', not its file's); absent
   * in records from before: the files' own. */
  sizes?: number[];
  cue: string | null;
  /** A compressed image (CHD, PBP, zip): its file's name and size, and
   * which of its discs (its seek indexes are in `indexes`). */
  archive?: { kind: LocalArchive["kind"]; disc: number; file: string; fileSize: number };
  /** A PlayStation disc's build hash (DuckStation's: picks its codes). */
  build?: string | null;
  /** Its LibCrypt subchannel data (an SBI file chosen with it, or in its
   * zip). */
  sbi?: Uint8Array | null;
  /** Chromium: the files' handles, to open them again next time (the
   * browser asks for permission again). */
  handles?: FileSystemFileHandle[];
  addedAt: number;
  playedAt: number | null;
  /** The BIOS last used with it (see `BiosChoice`). */
  bios?: string;
  /** The memory cards last used with it (local card ids; null: blank). */
  cards?: [string | null, string | null];
}

/** A BIOS file of the player's own. */
export interface LocalBios {
  /** SHA-256 of its bytes (hex). */
  hash: string;
  name: string;
  console: DiscConsole;
  bytes: Uint8Array;
  addedAt: number;
}

/** A memory card kept here. */
export interface LocalCard {
  id: string;
  name: string;
  console: DiscConsole;
  /** Its image; null until a game first writes it (a fresh card). */
  bytes: Uint8Array | null;
  updatedAt: number;
}

/** A save state of a local disc, in one of its slots. */
export interface LocalState {
  /** `${disc hash}/${slot}` */
  key: string;
  disc: string;
  slot: number;
  /** Gzipped, as the worker made it. */
  state: Uint8Array;
  shot: Blob | null;
  /** The BIOS it was saved with (a state loads with it only). */
  bios: string;
  savedAt: number;
}

/** A cartridge game chosen on this computer (its bytes are in `romData`). */
export interface LocalRom {
  /** Its checksum and size: `rom-<crc>-<size>` (see local-rom.ts). */
  hash: string;
  console: CartridgeConsole;
  /** No-Intro's title, else the file's name. */
  title: string;
  /** No-Intro knows it. */
  known: boolean;
  /** The file it came in. */
  file: string;
  size: number;
  /** What the game saved in its cartridge (a visitor's: a user's is on the
   * server). */
  save: Uint8Array | null;
  savedAt: number | null;
  addedAt: number;
  playedAt: number | null;
}

export interface LocalRomData {
  hash: string;
  bytes: Uint8Array;
}

/** A zipped disc's seek indexes (by track), built once (seconds per GB):
 * apart from the disc's record, being larger. */
export interface LocalIndexes {
  hash: string;
  indexes: [number, Uint8Array][];
}

type Stores = {
  discs: LocalDisc;
  bioses: LocalBios;
  cards: LocalCard;
  states: LocalState;
  indexes: LocalIndexes;
  roms: LocalRom;
  romData: LocalRomData;
};
type Store = keyof Stores;
const KEYS: Record<Store, string> = { discs: "hash", bioses: "hash", cards: "id", states: "key", indexes: "hash", roms: "hash", romData: "hash" };

let opened: Promise<IDBDatabase> | null = null;

function db(): Promise<IDBDatabase> {
  opened ??= new Promise((resolve, reject) => {
    // 2: the zipped discs' seek indexes. 3: cartridges.
    const req = indexedDB.open("texel", 3);
    req.onupgradeneeded = () => {
      for (const [name, keyPath] of Object.entries(KEYS)) {
        if (!req.result.objectStoreNames.contains(name)) req.result.createObjectStore(name, { keyPath });
      }
    };
    req.onsuccess = () => {
      // Another tab has a newer version of the site: let it in.
      req.result.onversionchange = () => {
        req.result.close();
        opened = null;
      };
      resolve(req.result);
    };
    req.onerror = () => reject(req.error ?? new Error("IndexedDB unavailable"));
  });
  // Unavailable (private mode in some browsers): asked again next time.
  opened.catch(() => (opened = null));
  return opened;
}

function request<T>(req: IDBRequest<T>): Promise<T> {
  return new Promise((resolve, reject) => {
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error ?? new Error("IndexedDB request failed"));
  });
}

async function store<S extends Store>(name: S, mode: IDBTransactionMode): Promise<IDBObjectStore> {
  return (await db()).transaction(name, mode).objectStore(name);
}

export async function all<S extends Store>(name: S): Promise<Stores[S][]> {
  return request((await store(name, "readonly")).getAll() as IDBRequest<Stores[S][]>);
}

export async function get<S extends Store>(name: S, key: string): Promise<Stores[S] | undefined> {
  return request((await store(name, "readonly")).get(key) as IDBRequest<Stores[S] | undefined>);
}

export async function put<S extends Store>(name: S, value: Stores[S]): Promise<void> {
  await request((await store(name, "readwrite")).put(value));
}

export async function remove(name: Store, key: string): Promise<void> {
  await request((await store(name, "readwrite")).delete(key));
}

/** Changes a record in place, if it is there. */
export async function update<S extends Store>(name: S, key: string, change: (v: Stores[S]) => void): Promise<void> {
  const v = await get(name, key);
  if (!v) return;
  change(v);
  await put(name, v);
}

/** A disc's save states, by slot. */
export async function statesOf(disc: string): Promise<LocalState[]> {
  return (await all("states")).filter((s) => s.disc === disc).sort((a, b) => a.slot - b.slot);
}

/** Asks the browser to keep this storage (not cleared when space runs
 * low): the player's saves are only here. */
export function keep(): void {
  void navigator.storage?.persist?.().catch(() => false);
}

/** SHA-256 of bytes, in hex. */
export async function sha256(...parts: BufferSource[]): Promise<string> {
  const total = parts.reduce((n, p) => n + p.byteLength, 0);
  const joined = new Uint8Array(total);
  let at = 0;
  for (const p of parts) {
    const bytes = p instanceof Uint8Array ? p : ArrayBuffer.isView(p) ? new Uint8Array(p.buffer, p.byteOffset, p.byteLength) : new Uint8Array(p);
    joined.set(bytes, at);
    at += bytes.length;
  }
  const digest = await crypto.subtle.digest("SHA-256", joined);
  return [...new Uint8Array(digest)].map((b) => b.toString(16).padStart(2, "0")).join("");
}
