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
  snes: ["sfc", "smc", "swc", "fig"],
  n64: ["z64", "n64", "v64"],
};
/** The largest cartridge. */
const LARGEST = 64 << 20;

const extension = (name: string) => name.match(/\.(\w+)$/)?.[1]?.toLowerCase() ?? "";
const isRom = (name: string) => Object.values(EXTENSIONS).some((e) => e.includes(extension(name)));

/** The programs some Super Nintendo cartridges' chips have, dumped apart from
 * the games: by No-Intro's names ("DSP4 (World) (Enhancement Chip).bin"), or
 * the plain ones ("dsp4.rom", "dsp1b.rom"). */
export const CHIPS = ["DSP1", "DSP1 B", "DSP2", "DSP3", "DSP4", "ST010", "ST011", "ST018"];
const chipOf = (name: string) => {
  const file = name.replace(/^.*[\\/]/, "");
  const found = /^(\w+(?: B)?) \([^)]*\) \(Enhancement Chip\)/.exec(file)?.[1] ?? /^(dsp\db?|st\d+)\.(bin|rom)$/i.exec(file)?.[1]?.toUpperCase().replace("1B", "1 B");
  return found && CHIPS.includes(found) ? found : null;
};
/** The largest program of a chip. */
const LARGEST_CHIP = 1 << 18;
const chipKey = (chip: string) => `chip-${chip}`;

/** The start of the logo every Game Boy cartridge holds. */
const LOGO = [0xce, 0xed, 0x66, 0x66];

/** A Nintendo 64's ROM in the order No-Intro lists it (and the console reads
 * it): files come with its bytes swapped by twos (.v64) or by fours (.n64). */
function inOrder(rom: Uint8Array): Uint8Array {
  const order = rom[0] === 0x37 ? [1, 0, 3, 2] : rom[0] === 0x40 ? [3, 2, 1, 0] : null;
  if (!order) return rom;
  const out = new Uint8Array(rom.length & ~3);
  for (let at = 0; at < out.length; at += 4) for (let k = 0; k < 4; k++) out[at + k] = rom[at + order[k]!]!;
  return out;
}

/** The console a ROM is for, by its file's name, else by its content. */
function consoleOf(name: string, rom: Uint8Array): CartridgeConsole | null {
  const ext = extension(name);
  for (const [console, known] of Object.entries(EXTENSIONS)) if (known.includes(ext)) return console as CartridgeConsole;
  if (LOGO.every((b, i) => rom[0x104 + i] === b)) return (rom[0x143] ?? 0) & 0x80 ? "gbc" : "gb";
  // A Nintendo 64's begins with these four, in one order or another.
  if ([0x80, 0x37, 0x12, 0x40].every((b) => rom.subarray(0, 4).includes(b))) return "n64";
  // A NES's file begins with "NES", and a Game Boy Advance cartridge has a
  // fixed byte before its version.
  if (rom[0] === 0x4e && rom[1] === 0x45 && rom[2] === 0x53 && rom[3] === 0x1a) return "nes";
  if (rom[0xb2] === 0x96 && rom[0x03] === 0xea) return "gba";
  // A Super Nintendo's header has a checksum and its complement.
  const head = rom.length % 1024 === 512 ? 512 : 0;
  for (const at of [0x7fc0, 0xffc0, 0x40ffc0]) {
    const word = (k: number) => (rom[head + at + k] ?? 0) | ((rom[head + at + k + 1] ?? 0) << 8);
    if ((word(0x1c) ^ word(0x1e)) === 0xffff && word(0x3c) >= 0x8000) return "snes";
  }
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
    if (!isRom(name) && !chipOf(name)) continue;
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

/** Keeps a ROM in this browser (one chosen again keeps its saves), or the
 * program of a cartridge's chip (null). */
async function keep(file: string, name: string, all: Uint8Array): Promise<LocalRom | null> {
  const chip = chipOf(name);
  if (chip) {
    if (all.length > LARGEST_CHIP) throw new Error(`${name} is too large for a chip's program.`);
    await store.put("romData", { hash: chipKey(chip), bytes: all });
    return null;
  }
  const guessed = consoleOf(name, all);
  // (What copiers put before a Super Nintendo's: No-Intro's files are
  // without.)
  const data = guessed === "snes" && all.length % 1024 === 512 ? all.slice(512) : guessed === "n64" ? inOrder(all) : all;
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
 * cancel. `onChips`: told of the chips whose programs were among them. */
export function addRoms(onChips?: (names: string[]) => void): Promise<LocalRom[]> {
  const input = document.createElement("input");
  return new Promise<LocalRom[]>((resolve, reject) => {
    input.type = "file";
    input.multiple = true;
    input.accept = [".zip", ".bin", ".rom", ...Object.values(EXTENSIONS).flatMap((all) => all.map((e) => `.${e}`))].join(",");
    input.hidden = true;
    input.oncancel = () => resolve([]);
    input.onchange = () => {
      keepAll([...(input.files ?? [])], onChips).then(resolve, reject);
    };
    // (In the page while it is used: nothing else holds on to it.)
    document.body.append(input);
    input.click();
  }).finally(() => input.remove());
}

async function keepAll(files: File[], onChips?: (names: string[]) => void): Promise<LocalRom[]> {
  const chips: string[] = [];
  const kept: LocalRom[] = [];
  const take = async (file: string, name: string, data: Uint8Array) => {
    const rom = await keep(file, name, data);
    if (rom) kept.push(rom);
    else chips.push(chipOf(name)!);
  };
  for (const file of files) {
    if (extension(file.name) === "zip") {
      const roms = await unzip(file);
      if (!roms.length) throw new Error(`${file.name} holds no game Texel knows (${accepted()}).`);
      for (const { name, data } of roms) await take(file.name, name, data);
    } else {
      if (file.size > LARGEST) throw new Error(`${file.name} is too large for a cartridge.`);
      await take(file.name, file.name, new Uint8Array(await file.arrayBuffer()));
    }
  }
  if (kept.length || chips.length) store.keep();
  if (chips.length) onChips?.(chips);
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

/** The chips' programs kept in this browser, by name. */
export async function chipsKept(): Promise<Record<string, Uint8Array>> {
  const found: Record<string, Uint8Array> = {};
  for (const chip of CHIPS) {
    const data = await store.get("romData", chipKey(chip)).catch(() => undefined);
    if (data) found[chip] = data.bytes;
  }
  return found;
}

/** Forgets a cartridge, with what was saved here. */
export async function forgetRom(hash: string) {
  for (const s of await store.statesOf(hash)) await store.remove("states", s.key);
  await store.remove("romData", hash);
  await store.remove("roms", hash);
}
