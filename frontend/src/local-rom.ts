// Cartridge games from the player's computer: reading the files chosen (a
// ROM, or a zip of it), telling which console each is for, and naming it
// (No-Intro's catalogue, by its checksum). A ROM is small: kept in this
// browser whole, so that it plays again without being chosen again.

import { api, type CartridgeConsole, type Details, type Platform } from "./api";
import * as store from "./local-store";
import type { LocalRom } from "./local-store";

/** What each console's files are called. */
const EXTENSIONS: Record<CartridgeConsole, readonly string[]> = {
  gb: ["gb", "sgb", "dmg"],
  gbc: ["gbc", "cgb"],
  gba: ["gba", "agb"],
  nes: ["nes"],
};
/** The largest cartridge. */
const LARGEST = 64 << 20;

const extension = (name: string) => name.match(/\.(\w+)$/)?.[1]?.toLowerCase() ?? "";
const isRom = (name: string) => Object.values(EXTENSIONS).some((e) => e.includes(extension(name)));

/** The start of the logo every Game Boy cartridge holds. */
const LOGO = [0xce, 0xed, 0x66, 0x66];

/** The console a ROM is for, by its file's name, else by its content. */
function consoleOf(name: string, rom: Uint8Array): CartridgeConsole | null {
  const ext = extension(name);
  for (const [console, known] of Object.entries(EXTENSIONS)) if (known.includes(ext)) return console as CartridgeConsole;
  if (LOGO.every((b, i) => rom[0x104 + i] === b)) return (rom[0x143] ?? 0) & 0x80 ? "gbc" : "gb";
  // A NES's file begins with "NES", and a Game Boy Advance cartridge has a
  // fixed byte before its version.
  if (rom[0] === 0x4e && rom[1] === 0x45 && rom[2] === 0x53 && rom[3] === 0x1a) return "nes";
  if (rom[0xb2] === 0x96 && rom[0x03] === 0xea) return "gba";
  return null;
}

const CRC_TABLE = Uint32Array.from({ length: 256 }, (_, n) => {
  for (let k = 0; k < 8; k++) n = n & 1 ? (n >>> 1) ^ 0xedb88320 : n >>> 1;
  return n;
});

export function crc32(data: Uint8Array): number {
  let crc = ~0;
  for (const b of data) crc = (crc >>> 8) ^ CRC_TABLE[(crc ^ b) & 0xff]!;
  return ~crc >>> 0;
}

async function inflate(data: Uint8Array): Promise<Uint8Array> {
  const stream = new Blob([data as Uint8Array<ArrayBuffer>]).stream().pipeThrough(new DecompressionStream("deflate-raw"));
  return new Uint8Array(await new Response(stream).arrayBuffer());
}

/** The ROMs in a zip, by its directory. */
async function unzip(file: File): Promise<{ name: string; data: Uint8Array }[]> {
  const zip = new Uint8Array(await file.arrayBuffer());
  const view = new DataView(zip.buffer);
  const damaged = () => new Error(`${file.name} is not a zip Texel can read.`);
  // The directory's own record is the last: 22 bytes, and a comment.
  let end = zip.length - 22;
  while (end >= 0 && view.getUint32(end, true) !== 0x06054b50) end--;
  if (end < 0) throw damaged();
  const found = [];
  let at = view.getUint32(end + 16, true);
  for (let n = view.getUint16(end + 10, true); n > 0; n--) {
    if (at + 46 > zip.length || view.getUint32(at, true) !== 0x02014b50) throw damaged();
    const [method, packed, size, offset] = [
      view.getUint16(at + 10, true),
      view.getUint32(at + 20, true),
      view.getUint32(at + 24, true),
      view.getUint32(at + 42, true),
    ];
    const names = view.getUint16(at + 28, true);
    const name = new TextDecoder().decode(zip.subarray(at + 46, at + 46 + names));
    at += 46 + names + view.getUint16(at + 30, true) + view.getUint16(at + 32, true);
    if (!isRom(name)) continue;
    if (size > LARGEST || offset + 30 > zip.length) throw damaged();
    const start = offset + 30 + view.getUint16(offset + 26, true) + view.getUint16(offset + 28, true);
    const data = zip.subarray(start, start + packed);
    if (method !== 0 && method !== 8) throw new Error(`${file.name}: ${name} is compressed in a way Texel does not read. Zip it again, or choose the file in it.`);
    found.push({ name, data: method === 8 ? await inflate(data) : data.slice() });
  }
  return found;
}

/** Its checksum and size: its key here, and on the server (see the
 * server's `rom_key`). */
export const romId = (rom: Uint8Array) => `rom-${crc32(rom).toString(16).padStart(8, "0")}-${rom.length.toString(16)}`;

export type CatalogDetails = { name: string; title: string; tags: string[]; details: Details | null };

/** What No-Intro calls it, if it knows it: on its console, or, for the two
 * Game Boys, on the other. */
async function named(console: CartridgeConsole, id: string) {
  const other: Partial<Record<CartridgeConsole, CartridgeConsole>> = { gb: "gbc", gbc: "gb" };
  for (const c of [console, other[console]]) {
    const entry = c && (await api.catalog(c, id).catch(() => null));
    if (entry) return { ...entry, console: c };
  }
  return null;
}

/** Keeps a ROM in this browser (one chosen again keeps its saves). */
async function keep(file: string, name: string, data: Uint8Array): Promise<LocalRom> {
  const guessed = consoleOf(name, data);
  if (!guessed) throw new Error(`${name} is not a game Texel knows: choose ${accepted()} files, or zips of them.`);
  const hash = romId(data);
  const known = await store.get("roms", hash).catch(() => undefined);
  const entry = await named(guessed, hash);
  const rom: LocalRom = {
    hash,
    console: entry?.console ?? known?.console ?? guessed,
    title: entry?.title ?? known?.title ?? name.replace(/^.*[\\/]/, "").replace(/\.\w+$/, ""),
    known: !!entry || (known?.known ?? false),
    file,
    size: data.length,
    save: known?.save ?? null,
    savedAt: known?.savedAt ?? null,
    addedAt: known?.addedAt ?? Date.now(),
    playedAt: known?.playedAt ?? null,
  };
  await store.put("romData", { hash, bytes: data });
  await store.put("roms", rom);
  return rom;
}

const accepted = () =>
  Object.values(EXTENSIONS)
    .map((e) => `.${e[0]}`)
    .join(", ");

/** The games among the files the player chooses, kept; empty when they
 * cancel. */
export function addRoms(): Promise<LocalRom[]> {
  const input = document.createElement("input");
  return new Promise<LocalRom[]>((resolve, reject) => {
    input.type = "file";
    input.multiple = true;
    input.accept = [".zip", ...Object.values(EXTENSIONS).flatMap((all) => all.map((e) => `.${e}`))].join(",");
    input.hidden = true;
    input.oncancel = () => resolve([]);
    input.onchange = () => {
      keepAll([...(input.files ?? [])]).then(resolve, reject);
    };
    // (In the page while it is used: nothing else holds on to it.)
    document.body.append(input);
    input.click();
  }).finally(() => input.remove());
}

async function keepAll(files: File[]): Promise<LocalRom[]> {
  const kept: LocalRom[] = [];
  for (const file of files) {
    if (extension(file.name) === "zip") {
      const roms = await unzip(file);
      if (!roms.length) throw new Error(`${file.name} holds no game Texel knows (${accepted()}).`);
      for (const { name, data } of roms) kept.push(await keep(file.name, name, data));
    } else {
      if (file.size > LARGEST) throw new Error(`${file.name} is too large for a cartridge.`);
      kept.push(await keep(file.name, file.name, new Uint8Array(await file.arrayBuffer())));
    }
  }
  if (kept.length) store.keep();
  return kept;
}

/** The cartridges kept in this browser for a console, last played first. */
export async function localRoms(c: Platform): Promise<LocalRom[]> {
  return (await store.all("roms").catch(() => [] as LocalRom[]))
    .filter((r) => r.console === c)
    .sort((a, b) => (b.playedAt ?? b.addedAt) - (a.playedAt ?? a.addedAt));
}

/** A cartridge's bytes. */
export async function romBytes(hash: string): Promise<Uint8Array> {
  const data = await store.get("romData", hash);
  if (!data) throw new Error("This game's file is no longer in this browser: add it again.");
  return data.bytes;
}

/** Forgets a cartridge, with what was saved here. */
export async function forgetRom(hash: string) {
  for (const s of await store.statesOf(hash)) await store.remove("states", s.key);
  await store.remove("romData", hash);
  await store.remove("roms", hash);
}
