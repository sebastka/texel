// Messages between the page and the emulator worker.

import type { Console } from "./api";
import type { DiscKept } from "./disc-reader";

/** A file of a disc image; `version`: of the server's file, for its blocks'
 * addresses (none: from the player's computer). */
export interface DiscFile {
  name: string;
  size: number;
  version?: string;
}

export interface StartMessage {
  type: "start";
  /** Which emulator: each is a module of its own, loaded on demand. */
  console: Console;
  /** (Empty: a console without one.) */
  biosId: string;
  gameId: string | null;
  /** (Of a console that has them.) The user's memory cards to insert, in slots 1 and 2 (null: a blank
   * card, not kept). */
  cards: Slots;
  cue: string | null;
  files: DiscFile[];
  /** The disc has an SBI file (LibCrypt protection). */
  sbi: boolean;
  canvas: OffscreenCanvas;
  /** Audio ring buffer (see audio.ts), or null without audio. */
  audio: SharedArrayBuffer | null;
  /** SingStar's USB adapter plugged in (a SingStar disc): the same for
   * every member of a room, whatever their microphones. */
  singstar: boolean;
  /** The ring the page records the microphones into (see audio.ts), at
   * `microphoneRate`; null without audio. */
  microphones: SharedArrayBuffer | null;
  microphoneRate: number;
  smooth: boolean;
  scale: number;
  /** Drawing on the GPU allowed, where the browser has WebGPU (at first
   * the user's choice for this browser, see `webgpuAllowed`; then
   * `ToWorker`'s "webgpu" while the game runs). */
  webgpu: boolean;
  /** Netplay: the room whose game this is, to run in step with it. */
  room: RoomSnapshot | null;
  /** Cheat and patch codes, from the start. */
  codes: CodeSet | null;
  /** A disc from the player's computer (`gameId` null), with what else
   * comes from the browser rather than the server (see `LocalStart`). */
  local: LocalStart | null;
  /** A cartridge (`gameId`'s only file, or one from the player's computer). */
  cartridge: CartridgeStart | null;
}

/** What an old game looks like: the first Game Boy's greens, or greys, or
 * the colours a Game Boy Color gives it (it then runs in one), or those of
 * the Super Game Boy, with its frame around the picture (the same). */
export type Shades = "greens" | "greys" | "color" | "super";

export interface BootRoms {
  gb: string | null;
  gbc: string | null;
  gba: string | null;
}

export interface CartridgeStart {
  shades: Shades;
  /** The boot ROMs to start by (BIOS ids), by console; the Game Boy
   * Advance's BIOS (none: Texel's own). */
  boot: BootRoms | null;
  /** The programs of cartridges' chips, by name: the library's (BIOS ids),
   * or those kept in the browser. */
  chips: Record<string, string | Uint8Array>;
  /** From the player's computer: its bytes, and what it saved when that is
   * kept in the browser (no `gameId`: written back through the page,
   * `cartridge-written`). */
  rom: Uint8Array | null;
  save: Uint8Array | null;
  /** Its file's name, for one of those. */
  name: string;
}

/** What a Nintendo 64's controllers take. */
export type Pak = "memory" | "rumble" | "none";

/** Controllers at most: one for each console linked; two otherwise. */
export const PORTS = 4;

/** Another console, linked to the first, and its cartridge. */
export interface OtherConsole {
  /** Its own, while the game runs: the room's, in one. */
  id: number;
  /** In a room: the member who brought it. */
  by: number;
  shades: Shades;
  /** Its bytes, or the library's game to fetch them of. */
  rom: Uint8Array | null;
  gameId: string | null;
  size: number;
  /** This player's (in a room: another member's may be linked). */
  mine: boolean;
  /** What it saved: on the server under this id, or kept by the page
   * (`save`, then `cartridge-written`), or not kept. */
  saveId: string | null;
  save: Uint8Array | null;
  kept: boolean;
}

/** What a game from the player's computer runs with: its files (read
 * here), the BIOS's bytes when it is the player's own (else `biosId`, a
 * server one), the memory cards kept in the browser (written back through
 * the page: `card-written`), its save states too (`local-state`). */
export interface LocalStart {
  /** The disc's files; a compressed image's one file (`archive`). */
  files: File[];
  /** A compressed image (CHD, PBP, zip): its tracks are read through the
   * files module, a zip's deflated ones with their seek indexes (by
   * track). */
  archive: LocalArchive | null;
  bios: Uint8Array | null;
  /** The cards' images (null: fresh, or a blank card not kept), and
   * whether each is kept (written back). */
  cards: [Uint8Array | null, Uint8Array | null];
  kept: [boolean, boolean];
  sbi: Uint8Array | null;
}

export interface LocalArchive {
  kind: "chd" | "pbp" | "zip";
  /** Which of its discs. */
  disc: number;
  indexes: [number, Uint8Array][];
}

/** A code enabled (see the core's `cheats`): its lines with its `?` digits
 * filled. */
export interface EnabledCode {
  name: string;
  body: string;
  activation: string;
}

/** The cheat and patch codes a game runs with, and what they need of the
 * emulator (the largest any asks). A netplay room shares its host's. */
export interface CodeSet {
  codes: EnabledCode[];
  /** The CPU's speed, in percent (100: the console's). */
  overclock: number;
  /** RAM, in MiB (2, or 8). */
  ramMiB: number;
  /** The picture shown 16:9 (a patch renders it so). */
  wide: boolean;
  /** No widescreen by the GTE (a patch does its own). */
  noGteWidescreen: boolean;
}

/** A memory card per slot: the user's card ids (null: none of theirs). */
export type Slots = [number | null, number | null];

/** Owners of each controller: member ids (several share a controller); the
 * third and fourth are of consoles linked. */
export type Ports = [number[], number[], number[], number[]];

/** The host holds the first controller. */
export const hostAlone = (host: number): Ports => [[host], [], [], []];

export type Half = "top" | "bottom" | "left" | "right";
/** Split screen: the half controller 1 sees (controller 2 sees the other);
 * null: everyone sees the whole screen. */
export type SplitView = Half | null;

/** What a player needs of the room to run its game in step: who is
 * there, who hosts, the epoch, the controllers and split screen. */
export interface RoomSnapshot {
  me: number;
  host: number;
  epoch: number;
  members: { id: number; name: string; registered: boolean; rtt: number | null }[];
  ports: Ports;
  /** The host handed out the controllers (no automatic second one). */
  assigned: boolean;
  view: SplitView;
  /** Rollback rather than lockstep (the room's, from the server). */
  rollback: boolean;
}

export interface Member {
  id: number;
  name: string;
  host: boolean;
  /** Signed in: may take over as the host. */
  registered: boolean;
  me: boolean;
  /** Runs the game in step. */
  playing: boolean;
  /** Round trip to the server, in ms. */
  rtt: number | null;
}

/** A room's game, as the player runs it. */
export interface NetStatus {
  /** syncing (guests) → playing ⇄ stalled → ended. */
  state: "syncing" | "playing" | "stalled" | "ended";
  epoch: number;
  me: number;
  members: Member[];
  ports: Ports;
  assigned: boolean;
  /** This member's input delay, in frames. */
  delay: number | null;
  /** Rollback rooms: frames run ahead on predicted inputs now, and the
   * frames replayed in the last few seconds (corrections). */
  rollback: { ahead: number; replayed: number } | null;
  /** Members the game waits for, while stalled. */
  waitingFor: string[];
  /** Set by the host. */
  view: SplitView;
  /** The half hidden from this member, under the split view. */
  hidden: Half | null;
  note: string | undefined;
}

export interface ChatLine {
  /** null: a notice (someone joined, left...). */
  from: number | null;
  name: string;
  text: string;
  /** Unix ms. */
  at: number;
}

/** What a Super Nintendo takes in a controller's place. */
export type Pointer = "mouse" | "scope" | "justifier";

/** Where a light gun points, from the canvas's corner (0 to 1), and its two
 * buttons. */
export interface GunAim {
  x: number;
  y: number;
  trigger: boolean;
  second: boolean;
}

export type ToWorker =
  | StartMessage
  | { type: "buttons"; ports: number[] }
  /** Sticks of each port: left X, left Y, right X, right Y (0-255). */
  | { type: "axes"; ports: Axes[] }
  | { type: "analog-button"; port: number }
  | { type: "pause"; paused: boolean }
  /** The player goes: the worker saves the memory cards, then `stopped`. */
  | { type: "stop" }
  /** PlayStation enhancements: precise geometry (GPU), widescreen. */
  | { type: "precise"; on: boolean }
  /** The codes enabled from now on (see `CodeSet`). */
  | { type: "codes"; set: CodeSet }
  | { type: "widescreen"; on: boolean }
  /** Fast-forward: frames as fast as the machine runs them, without sound. */
  | { type: "fast"; on: boolean }
  /** Whether the audio output plays: frames are then paced by it. */
  | { type: "audio"; running: boolean }
  /** Size of the canvas on screen, in device pixels: the worker scales frames to it. */
  | { type: "viewport"; width: number; height: number }
  /** Draw on the GPU (WebGPU) from now on, or in software, on this new
   * canvas (one has a single kind of context for good); answered by
   * "renderer". */
  | { type: "webgpu"; on: boolean; canvas: OffscreenCanvas }
  /** Smooth (bilinear) or sharp (nearest-neighbour) scaling. */
  | { type: "smooth"; smooth: boolean }
  /** Internal resolution multiplier, 1 to 4. */
  | { type: "scale"; scale: number }
  | { type: "reset" }
  /** Goes back in the game while on. */
  | { type: "rewind"; on: boolean }
  /** The first Game Boy's shades, greens or greys. */
  | { type: "look"; look: Shades }
  /** One more console is linked; that one no more. */
  | { type: "link"; console: OtherConsole }
  /** What is plugged in a controller of the Nintendo 64's. */
  | { type: "pak"; port: number; pak: Pak }
  | { type: "unlink"; id: number }
  /** What the cartridge's camera sees: 128 by 112, black to white. */
  | { type: "seen"; view: Uint8Array }
  | { type: "light"; light: number }
  /** A light gun's aim, from the canvas's corner (0 to 1); null: not
   * plugged in. */
  | { type: "gun"; aim: GunAim | null }
  /** What is plugged in a controller's place (a Super Nintendo's). */
  | { type: "point-with"; pointer: Pointer | null }
  /** Its mouse moved, in the canvas's pixels; its left and right buttons. */
  | { type: "mouse"; right: number; down: number; buttons: [boolean, boolean] }
  | { type: "printer"; on: boolean }
  | { type: "wireless"; on: boolean }
  | { type: "cards"; name: string; file: Uint8Array }
  | { type: "save-state"; slot: number }
  /** `data`: a local disc's state (gzipped), from the browser's store. */
  | { type: "load-state"; slot: number; data?: Uint8Array }
  /** Opens the lid, then closes it on another disc of the game. */
  | { type: "swap"; gameId: string; cue: string | null; files: DiscFile[]; sbi: boolean }
  /** Keep the server's disc whole on this computer, or no more; answered
   * by "disc-kept". */
  | { type: "keep-disc"; on: boolean }
  /** The running game becomes the room's (the host's, as it is). */
  | { type: "net-attach"; room: RoomSnapshot }
  /** A message from the room. */
  | { type: "net-in"; data: string | ArrayBuffer }
  /** Host: who drives each controller. */
  | { type: "net-ports"; ports: Ports }
  /** Split screen (the page tells the others). */
  | { type: "net-view"; view: SplitView }
  | { type: "net-leave" };

export type Axes = [number, number, number, number];


export type FromWorker =
  /** Controller state, sent when it changes: analog mode and rumble (0-1). */
  | { type: "pad"; port: number; analog: boolean; small: number; large: number }
  /** renderer: what the PS2 runs on beyond software (the GS on WebGPU, the
   * EE's code compiled), or null. */
  /** precise: precise geometry can be shown (the PlayStation's, drawn on
   * the GPU or in the drawing worker). webgpu: drawing on the GPU. */
  | { type: "started"; pal: boolean; bios: string; renderer: string | null; precise: boolean; webgpu: boolean }
  /** After a "webgpu": what draws now, as in `started`. `error`: it stayed
   * as it was, on the canvas it had, and why. */
  | { type: "renderer"; renderer: string | null; precise: boolean; webgpu: boolean; error?: string }
  /** Codes the core refused, and why. */
  | { type: "codes-refused"; refused: [string, string][] }
  /** `frameMs`, `frameMsMax`: the second's emulation time per frame, on
   * average and at most (in the worker, drawing elsewhere excluded). */
  | { type: "stats"; fps: number; width: number; height: number; pal: boolean; frameMs: number; frameMsMax: number }
  /** The resolution drawn changed: lowered while emulation lags (`chosen`:
   * the one chosen, which it returns to). */
  | { type: "auto-scale"; scale: number; chosen: number }
  | { type: "saved"; slot: number }
  /** The cartridge's memory is on the server. */
  | { type: "cartridge-saved" }
  /** What the game saved in a cartridge the page keeps; `of`: the linked
   * console's id (0: the first one's). */
  | { type: "cartridge-written"; data: Uint8Array; of: number }
  /** What the cartridge and its console have (see `senses` in
   * crates/web-cartridge). */
  | { type: "senses"; senses: string[] }
  /** The picture's size, as it changes (a cartridge's console). */
  | { type: "size"; width: number; height: number }
  /** The consoles linked now, from the second on; or why one cannot be. */
  | { type: "linked"; ids: number[]; wireless: boolean; cards: boolean; error?: string }
  /** A file of cards was taken, or why not. */
  | { type: "cards-taken"; name: string; error: string | null }
  /** Paper came out of the printer: 160 dots a line, 0 (white) to 3. */
  | { type: "print"; lines: Uint8Array }
  | { type: "swapped"; gameId: string }
  /** What is kept of the server's disc on this computer, as it changes. */
  | ({ type: "disc-kept" } & DiscKept)
  /** The game waits for the server to give its disc (the worker answers
   * nothing until then), or goes on. */
  | { type: "disc-wait"; waiting: boolean }
  | { type: "state-saved"; slot: number }
  /** A local disc's memory card, written by the game: for the page to keep. */
  | { type: "card-written"; slot: number; data: Uint8Array }
  /** A local disc's save state (gzipped) and screenshot, for the page to
   * keep; `state-saved` follows once it is kept. */
  | { type: "local-state"; slot: number; state: Uint8Array; shot: Blob | null }
  | { type: "state-loaded"; slot: number }
  | { type: "net"; status: NetStatus }
  /** A message for the room. */
  | { type: "net-out"; data: string | Uint8Array; datagram?: boolean }
  /** A warning or an error the worker told the console (diagnostics.ts). */
  | { type: "log"; level: "error" | "warning"; text: string }
  | { type: "stopped" }
  | { type: "error"; message: string };

/** Milliseconds on a clock the page and its workers share (each one's
 * `performance.now()` counts from its own start): for round trips timed by
 * a stamp the page sets and a worker reads. */
/** Netplay's hidden half, as the GPU's presentation takes it. */
export const HIDDEN_CODES = { top: 1, bottom: 2, left: 3, right: 4 } as const;

export const sharedNow = () => performance.timeOrigin + performance.now();
