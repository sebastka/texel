// The emulator, in a dedicated worker: it runs frames, draws them on the
// transferred canvas, feeds the audio ring and saves memory cards.

import { picturesCopied } from "./canvas-format";
import init, { Emulator } from "./wasm/texel_web.js";
// Types only: the PS2's module is imported when a PS2 session starts.
import type { Ps2Emulator } from "./wasm/texel_web_ps2.js";
import { Downsampler, RING_FRAMES, Ring } from "./audio";
import { cartridgeModule } from "./cartridge-module";
import { TRAITS } from "./consoles";
import type { Machine, RoomMachine } from "./machine";
import type { FromDrawer, ToDrawer } from "./draw-worker";
import { GS_DATA_BYTES, OPS_BYTES, Pipe, RECORDS_BYTES, Vu1Link } from "./vu1-pipe";
import { GsClient } from "./gs-client";
import { canDrawElsewhere, RdpClient } from "./rdp-client";
import { fetchRom } from "./rom";
import type { ToGs } from "./gs-worker";
import type { ToVu1 } from "./vu1-worker";
import { optimisesLate, Warmer } from "./warmer";
import { type Painter, painter as makePainter, placed } from "./paint";
import { SOUND_RATE, Session } from "./netplay";
import { cardUrl, type CartridgeConsole } from "./api";
import { ServerDisc, START } from "./disc-reader";
import { type Axes, type CodeSet, type DiscFile, type FromWorker, type GunAim, HIDDEN_CODES, type OtherConsole, PORTS, type Ports, type RoomSnapshot, type Slots, type StartMessage, type ToWorker } from "./protocol";

const scope = self as unknown as DedicatedWorkerGlobalScope;
const post = (msg: FromWorker) => scope.postMessage(msg);

// The console's warnings and errors go to the page too, which may be asked
// to record them (diagnostics.ts).
for (const [name, level] of [
  ["error", "error"],
  ["warn", "warning"],
] as const) {
  const said = console[name].bind(console);
  console[name] = (...args: unknown[]) => {
    said(...args);
    post({ type: "log", level, text: args.map(String).join(" ") });
  };
}

/** Audio kept queued: enough to ride out a slow frame, little latency. */
const AUDIO_TARGET = 3 * 1024;
const MEMCARD_SLOTS = [0, 1];
/** How often memory cards the game wrote go to the server: soon after a
 * save, so that closing the page loses nothing. */
const CARDS_EVERY_MS = 2000;

/** The console that runs, whichever it is; and as what it is, for what only
 * the PlayStation's or the PS2's module does. */
let emu: Machine | null = null;
let ps1: Emulator | null = null;
let ps2: Ps2Emulator | null = null;
let traits = TRAITS.ps1;
/** Drawing on the PS2's GS on the GPU: frames go to the canvas through
 * WebGPU. (The PlayStation's scaled drawing on the GPU is the drawing
 * worker's: `drawerGpu`.) */
let gpu: { present(width: number, height: number, smooth: boolean, hidden: number): void; readonly renderer: string | undefined } | null =
  null;
/** The PS2's GS on the GPU in a worker of its own (gs-worker.ts), which has
 * the canvas; or that worker, WebGPU having failed there, painting the
 * pictures drawn here in software. */
let gsClient: GsClient | null = null;
let gsPaint: Worker | null = null;
/** The Nintendo 64's drawing, in a worker of its own, which has the canvas. */
let rdp: RdpClient | null = null;
/** Its graphics card, as `RdpClient.gpu`. */
let rdpGpu: string | null = null;
/** What is compiled to WebAssembly (the PS2's EE and VUs, the PlayStation's
 * CPU), for the player's status; null: all interpreted. */
let compiled: string | null = null;
let ring: Ring | null = null;
/** SingStar's microphones (PS2): the ring the page records into, and its
 * rate. */
let microphones: Ring | null = null;
let microphoneRate = 48_000;
/** In a room: the microphones at netplay's rate, sent with the inputs
 * rather than given to the console here. */
let roomSound: Downsampler | null = null;
/** The PS2 module's gzip (see netplay's states), once it is loaded. */
let ps2Gzip: { gzip: (d: Uint8Array) => Uint8Array; gunzip: (d: Uint8Array) => Uint8Array } | null = null;
/** Paints pictures drawn here (software, without a drawing worker). */
let painter: Painter | null = null;
/** The PlayStation's module's memory, where its pictures are (`picture`);
 * null for the PS2. */
let ps1Memory: WebAssembly.Memory | null = null;
/** The PlayStation's scaled picture drawn in another worker (see
 * draw-worker.ts): it, whether it is ready for more, the recordings not
 * sent yet, a screenshot awaited. */
let drawer: Worker | null = null;
let drawerReady = false;
/** The drawing worker starting (see `openDrawer`). */
let drawerStarted: Promise<void> | null = null;
/** The drawing worker on the GPU: the adapter's name (empty when the
 * browser does not tell); null: in software. */
let drawerGpu: string | null = null;
let drawings: ArrayBuffer[] = [];
let screenshotWanted: ((b: Blob | null) => void) | null = null;
/** Deferred drawing (see `updateDeferral`): on, and where the drawing
 * worker answers a fetch of the native VRAM (a flag, then the pixels). */
let deferred = false;
let vramShared: SharedArrayBuffer | null = null;
/** A fetch of VRAM failed: the machine is not to be trusted any more. */
let vramLost = false;
const VRAM_PIXELS = 1024 * 512;
/** Resolution: as chosen, and as drawn (lower while emulation lags). */
let chosenScale = 1;
let autoScale = 1;
/** Milliseconds per frame, averaged: emulating it, drawing it elsewhere. */
let emuMs = 0;
let drawMs = 0;
/** Netplay: time spent running frames again (rollback) since the last
 * frame, which it adds to that frame's cost. */
let spentMs = 0;
/** Seconds running behind (or with room to spare), and until when not to
 * change the resolution again. */
let behindFor = 0;
let roomFor = 0;
let holdUntil = 0;
let canvas: OffscreenCanvas | null = null;
/** The frame at its native size, scaled from there onto `canvas`. */
let viewport = { width: 640, height: 480 };
let smooth = false;
let gameId: string | null = null;
/** A disc from the player's computer: its files, read here; whether its
 * memory cards are kept (by the page, in the browser). */
let localFiles: File[] | null = null;
/** A compressed image from the player's computer: its tracks' reader. */
let localArchive: { read(file: number, offset: number, length: number): Uint8Array } | null = null;
let localReader: FileReaderSync | null = null;
let localKept: [boolean, boolean] = [false, false];
/** A visitor's game from their computer: the page keeps what it saves. */
let pageKeeps = false;
/** The user's memory cards in the two slots (ids; null: a blank card,
 * not kept). */
let cards: Slots = [null, null];
/** Recorded with save states, which load only with it. */
let biosId = "";
/** The memory cards (or the cartridge) are this user's, and saved: not a netplay guest's
 * copies of the host's. */
let ownCards = false;
/** Netplay: the room this player joins once its emulator is ready, and
 * the room's messages that came before. */
let pendingRoom: RoomSnapshot | null = null;
let netQueue: (string | ArrayBuffer)[] = [];
/** The codes chosen before the emulator was ready. */
let pendingCodes: CodeSet | null = null;
let paused = false;
/** No frame runs: the GS is changing hands (see `switchPs2`). */
let held = false;
/** Fast-forward (not in netplay): frames back to back, no sound. */
let fast = false;
/** Going back in the game, by the page's button. */
let rewindAsked = false;
/** Going back now. */
let rewinding = false;
/** The page's audio plays (browsers wait for a click): frames follow it. */
let audioRunning = false;
let timer: ReturnType<typeof setTimeout> | undefined;
let nextFrameAt = 0;
let frames = 0;
/** The second's emulation time, for the stats: total and slowest frame. */
let frameMsTotal = 0;
let frameMsMax = 0;
let cardsCheckedAt = 0;
let statsAt = 0;
/** Netplay session (the room's game), if any. */
let net: Session | null = null;
/** Local controllers, applied before each frame (or sent, in netplay). */
const local: { buttons: number[]; axes: Axes[] } = {
  buttons: Array.from({ length: PORTS }, () => 0),
  axes: Array.from({ length: PORTS }, () => [128, 128, 128, 128]),
};

/** In step with a room (or waiting to be): no fast-forward then. */
const inStep = () => net !== null && (net.lockstep || net.waiting);

/** A session ends for another to begin. */
let again = false;

/** Runs the game in step with the room (see netplay.ts). */
function joinRoom(room: RoomSnapshot) {
  // Consoles linked here are not the room's.
  if (!net || net.ended) unlinkAll();
  brought.clear();
  // (Its next session, of the same game: not left.)
  again = net !== null && !net.ended;
  net?.close();
  again = false;
  net = new Session(room, {
    // (Rooms play the consoles whose modules have what the session asks.)
    emu: () => emu as RoomMachine | null,
    runFrame,
    spent: (ms) => (spentMs += ms),
    status: (status) => {
      if (again) return;
      post({ type: "net", status });
      if (status.state === "ended") leftRoom();
      else {
        holders = { ports: status.ports, me: status.me };
        showMine();
      }
    },
    ready: async () => void (await Promise.all([...others.values()].map((o) => o.ready))),
    onCartridge: (id, save) => brought.set(id, save),
    send: (data) => scope.postMessage({ type: "net-out", data } satisfies FromWorker, typeof data === "string" ? [] : [data.buffer]),
    sendDatagram: (data) => scope.postMessage({ type: "net-out", data, datagram: true } satisfies FromWorker, [data.buffer]),
    // The PS2's states at once (see its gzip), the PlayStation's streamed.
    gzip: (data, decompress = false) => {
      const z = ps2Gzip;
      if (!z) return compress(data, "gzip", decompress);
      return Promise.resolve().then(() => (decompress ? z.gunzip(data) : z.gzip(data)));
    },
    onStarted: () => draw(),
    takeSound: (frames) => {
      if (!microphones) return null;
      const sung = microphones.drain();
      // No microphone recorded (none, or not allowed): nothing to send.
      if (!roomSound && !sung.length) return null;
      roomSound ??= new Downsampler(microphoneRate, SOUND_RATE, SOUND_RATE / 5);
      roomSound.push(sung);
      return roomSound.take(frames);
    },
  }, !traits.rollback);
  emu?.setTogether?.(true);
  // Rollback keeps the machine every frame: VRAM drawn here, where it is
  // read (the core fetches it before then).
  updateDeferral();
  net.input = { buttons: local.buttons[0]!, axes: local.axes[0]! };
  for (const data of netQueue) net.receive(data);
  netQueue = [];
}

/** Another console, linked to the first or about to be. */
interface Other {
  console: OtherConsole;
  /** Its cartridge is at hand in the module (or could not be got). */
  ready: Promise<void>;
  here: boolean;
  /** This player's: what its cartridge had saved. */
  save: Uint8Array;
  /** The epoch of the room in which the host was sent that. */
  brought: number | null;
  /** It could not be linked. */
  failed: boolean;
}

/** By their ids. */
const others = new Map<number, Other>();
/** Host: what members say their consoles' cartridges have saved. */
const brought = new Map<number, Uint8Array>();
/** The ids of those linked, as last told. */
let linkedTold = "";
let wirelessTold = false;
let cardsTold = false;

const linkedNow = (): number[] => [...(emu?.linked?.() ?? [])];

/** What is linked are Game Boy cartridges in Transfer Paks, not consoles. */
const paks = () => emu?.placeNext !== undefined && /\bpak-/.test(emu.senses ?? "");

/** Tells the page which consoles are linked, when that changed. */
function tellLinked(error?: string) {
  const ids = linkedNow();
  const wireless = emu?.isWireless?.() ?? false;
  const now = ids.join();
  const cards = emu?.takesCards?.() ?? false;
  const same = wireless === wirelessTold && cards === cardsTold;
  if (now === linkedTold && same && error === undefined) return;
  linkedTold = now;
  [wirelessTold, cardsTold] = [wireless, cards];
  if (net && !net.ended) showMine();
  else emu?.show?.(PORTS);
  post({ type: "linked", ids, wireless, cards, error });
}

/** One more console: in a room, linked once its save is here too (see
 * `linkInRoom`); else at once. */
async function link(console: OtherConsole) {
  const e = emu;
  if (!e?.prepare || !e.plug) return;
  const here = () => others.get(console.id) === other;
  const load = async () => {
    const rom = console.rom ?? (await fetchRom(fileUrl(console.gameId!), console.size));
    if (!rom) throw new Error("its cartridge's file was not found");
    if (console.mine) other.save = console.save ?? (console.saveId ? await fetchBytes(saveUrl(console.saveId)) : null) ?? new Uint8Array();
    if (here()) e.prepare!(console.id, rom, console.shades);
  };
  const other: Other = { console, ready: Promise.resolve(), here: false, save: new Uint8Array(), brought: null, failed: false };
  others.set(console.id, other);
  const loading = load();
  other.ready = loading.catch(() => undefined);
  try {
    await loading;
    if (!here()) return;
    other.here = true;
    if (net && !net.ended) return;
    e.plug(console.id, other.save);
  } catch (err) {
    if (here()) others.delete(console.id);
    e.forget?.(console.id);
    throw err;
  }
  tellLinked();
}

/** That one no more, its save kept. (In a room, the host takes it from the
 * machine, and the others get its state.) */
function unlink(id: number) {
  const e = emu;
  if (!e?.unplug) return;
  keepOthers(e, true);
  if (unsavedCartridges.size) void saveMemoryCards();
  others.delete(id);
  brought.delete(id);
  e.forget?.(id);
  if (!net || net.ended) e.unplug(id);
  tellLinked();
}

/** Alone. */
function unlinkAll() {
  for (const id of new Set([...others.keys(), ...linkedNow()])) unlink(id);
}

/** In a room, each member says what its cartridge has saved, and the host
 * links and takes away what the room did. */
function linkInRoom(room: Session) {
  if (!emu?.linked || (!others.size && !linkedTold)) return;
  const linked = linkedNow();
  for (const [id, o] of others) {
    if (!o.console.mine || !o.here || linked.includes(id) || o.brought === room.now) continue;
    o.brought = room.now;
    void room.sendCartridge(id, o.save);
  }
  let error: string | undefined;
  if (room.isHost && room.lockstep) {
    for (const id of linked.filter((l) => !others.has(l))) {
      const k = linkedNow().indexOf(id) + 1;
      room.change((m) => m.unplug!(id));
      if (!paks()) room.unlinked(k, linkedNow().length);
    }
    for (const [id, o] of others) {
      const save = brought.get(id);
      if (!save || !o.here || o.failed || linked.includes(id)) continue;
      brought.delete(id);
      try {
        if (paks()) {
          // In the controller that member plays with.
          const port = holders?.ports.findIndex((ids) => ids.includes(o.console.by)) ?? -1;
          room.change((m) => {
            if (port >= 0) m.placeNext?.(port);
            m.plug!(id, save);
          });
          continue;
        }
        room.change((m) => m.plug!(id, save));
        room.linked(linkedNow().length, o.console.by);
      } catch (err) {
        o.failed = true;
        error = err instanceof Error ? err.message : String(err);
      }
    }
  }
  tellLinked(error);
}

/** Who holds the room's controllers, as last told. */
let holders: { ports: Ports; me: number } | null = null;

/** In a room, each sees and hears the console they play on; who holds none
 * (or several), all. */
function showMine() {
  if (paks()) return;
  const count = 1 + linkedNow().length;
  const mine = holders ? [0, 1, 2, 3].filter((port) => port < count && holders!.ports[port]!.includes(holders!.me)) : [];
  emu?.show?.(mine.length === 1 ? mine[0]! : PORTS);
}

/** The room is left: a host plays on, alone. */
function leftRoom() {
  emu?.setTogether?.(false);
  holders = null;
  unlinkAll();
}

/** The running game's disc, on the server. */
let disc: ServerDisc | null = null;

/** Reads bytes of a disc image file. Synchronous: the core reads sectors in
 * the middle of an instruction. */
function readFile(file: number, offset: number, length: number): Uint8Array {
  // From the player's computer: at once.
  if (localArchive) return localArchive.read(file, offset, length);
  if (localFiles) {
    localReader ??= new FileReaderSync();
    const f = localFiles[file];
    if (!f) throw new Error(`no file ${file}`);
    return new Uint8Array(localReader.readAsArrayBuffer(f.slice(offset, offset + length)));
  }
  if (!disc) throw new Error("no disc");
  return disc.read(file, offset, length);
}

/** A game's disc on the server, not opened yet. */
function serverDisc(id: string, files: DiscFile[]): ServerDisc {
  return new ServerDisc(id, files, (kept) => post({ type: "disc-kept", ...kept }), (waiting) => post({ type: "disc-wait", waiting }));
}

/** A library's cartridge, whole. */
const fileUrl = (id: string) => `/api/games/${encodeURIComponent(id)}/files/0`;

async function fetchBytes(url: string): Promise<Uint8Array | null> {
  const resp = await fetch(url, { cache: "no-store" });
  if (resp.status === 404) return null;
  if (!resp.ok) throw new Error(`${url}: HTTP ${resp.status}`);
  return new Uint8Array(await resp.arrayBuffer());
}

/** The SBI file of a disc protected by LibCrypt: the subchannel data its
 * protection checks, which disc images do not keep. */
function fetchSbi(id: string): Promise<Uint8Array | null> {
  return fetchBytes(`/api/games/${encodeURIComponent(id)}/sbi`);
}

/** What the console runs on, for the player's status: drawing on the GPU,
 * code compiled. */
function renderer(): string | null {
  const adapter = gpu ? (gpu.renderer ?? "") : (drawerGpu ?? rdpGpu);
  const parts = [adapter !== null ? (adapter ? `WebGPU (${adapter})` : "WebGPU") : null, compiled];
  const shown = parts.filter((p) => p !== null);
  return shown.length > 0 ? shown.join(" · ") : null;
}

/** Whether this browser has WebGPU, with an adapter: asked before the
 * canvas is given to it, since a canvas has one kind of context for good. */
async function webgpu(): Promise<boolean> {
  const gpu = (navigator as unknown as { gpu?: { requestAdapter(): Promise<unknown> } }).gpu;
  if (!gpu) return false;
  try {
    return (await gpu.requestAdapter()) !== null;
  } catch {
    return false;
  }
}

function gpuFailed(e: unknown): null {
  console.warn("Drawing on the GPU failed, drawing in software:", e);
  return null;
}

/** VU1 in a worker of its own (vu1-worker.ts), where there are cores to
 * spare: it runs while the EE goes on. Needs SharedArrayBuffer (the page is
 * cross-origin isolated). Handed over once that worker has loaded: this one
 * then blocks on the pipe at syncs, and a nested worker's loading goes
 * through its parent (blocked, it would never finish). */
async function loadVu1Worker(gs: GsClient | null): Promise<Vu1 | null> {
  if (!globalThis.crossOriginIsolated || navigator.hardwareConcurrency < 4) return null;
  const ops = Pipe.create(OPS_BYTES);
  const records = Pipe.create(RECORDS_BYTES);
  // With the GS in a worker (`gs`), VU1's GIF data goes there directly.
  const gsData = gs ? Pipe.create(GS_DATA_BYTES) : undefined;
  const worker = new Worker(new URL("./vu1-worker.ts", import.meta.url), { type: "module" });
  const loaded = new Promise<void>((resolve) => (worker.onmessage = () => resolve()));
  worker.postMessage({ ops, records, compiler: compiled !== null, gsData } satisfies ToVu1);
  await loaded;
  worker.onmessage = null;
  if (gsData) gs?.attachVu1(gsData);
  return { worker, link: new Vu1Link(ops, records), direct: gsData !== undefined };
}

interface Vu1 {
  worker: Worker;
  link: Vu1Link;
  /** Its GIF data goes to the GS worker directly. */
  direct: boolean;
}

/** VU1's worker, running it; null: VU1 runs here. */
let vu1: Vu1 | null = null;

/** VU1 runs in `next` from now on (null: here), no longer in the one before. */
function useVu1Worker(ps2emu: Ps2Emulator, next: Vu1 | null) {
  if (next) {
    const { link, direct } = next;
    ps2emu.setVu1Worker(
      (batch: Uint8Array) => link.send(batch),
      (upto?: number) => link.wait(upto),
      direct,
    );
  }
  vu1?.worker.terminate();
  vu1 = next;
}

/** The PS2's GS draws in `client`'s worker from now on. */
function useGsClient(ps2emu: Ps2Emulator, client: GsClient) {
  ps2emu.setGsWorker(
    (bytes: Uint8Array) => client.send(bytes),
    () => client.read(),
    typeof SharedArrayBuffer !== "undefined" && scope.crossOriginIsolated ? (first: number, words: number) => client.fetch(first, words) : undefined,
  );
  client.onError = (message) => post({ type: "error", message: `drawing: ${message}` });
  gsClient = client;
  // (Frames are shown through `gsClient`: see `draw`.)
  gpu = { present: () => undefined, renderer: client.renderer };
}

async function start(msg: StartMessage) {
  traits = TRAITS[msg.console];
  switch (msg.console) {
    case "ps1":
    case "ps2":
      emu = await startDiscConsole(msg);
      break;
    default:
      emu = await startCartridge(msg);
  }
  if (pendingCodes?.codes.length) applyCodes(emu, pendingCodes);
  canvas = msg.canvas;
  if (drawerStarted) {
    await drawerStarted;
    ps1?.setDrawingElsewhere(true);
  } else if (emu.drawElsewhere && canDrawElsewhere()) {
    useRdp(emu, await RdpClient.start(canvas, msg.webgpu));
  } else if (!gpu && !gsPaint) {
    // On the GPU, the canvas is WebGPU's: no 2D context. (With the GS
    // worker, it is that worker's.)
    painter = makePainter(canvas, traits.pixel);
  }
  smooth = msg.smooth;
  ring = msg.audio ? new Ring(msg.audio) : null;
  chosenScale = autoScale = msg.scale;
  emu.setResolutionScale?.(msg.scale);
  post({ type: "started", pal: emu.isPal, bios: emu.biosInfo?.() ?? "", ...drawing() });
  if (msg.room) pendingRoom = msg.room;
  if (pendingRoom) joinRoom(pendingRoom);
  pendingRoom = null;
  nextFrameAt = performance.now();
  statsAt = nextFrameAt;
  schedule(0);
}

/** The Nintendo 64 is drawn there from now on. */
function useRdp(e: Machine, next: RdpClient) {
  next.onError = (m) => console.error("The drawing worker failed:", m);
  e.drawElsewhere!(next.send, next.answer);
  rdp?.retire();
  rdp = next;
  rdpGpu = next.gpu;
}

/** A PlayStation or a PS2: its BIOS, its disc if any, its memory cards. */
async function startDiscConsole(msg: StartMessage): Promise<Machine> {
  biosId = msg.biosId;
  gameId = msg.gameId;
  localFiles = msg.local?.files ?? null;
  localKept = msg.local?.kept ?? [false, false];
  pageKeeps = localFiles !== null && !gameId;
  localArchive = null;
  const archive = msg.local?.archive;
  if (archive && localFiles?.[0]) {
    // Its tracks through the files module, read from the file as needed.
    const files = await import("./wasm/texel_web_files.js");
    await files.default();
    const file = localFiles[0];
    localReader ??= new FileReaderSync();
    const reader = localReader;
    const read = (offset: number, length: number) => new Uint8Array(reader.readAsArrayBuffer(file.slice(offset, offset + length)));
    const opened = files.DiscArchive.open(archive.kind, file.size, read, archive.disc);
    for (const [track, bytes] of archive.indexes) opened.setIndex(track, bytes);
    localArchive = opened;
  }
  // What is known and kept of the server's disc, while the BIOS comes.
  disc = gameId && !localFiles ? serverDisc(gameId, msg.files) : null;
  // A guest's game goes on from the host's: nothing leads to its first read.
  if (msg.room !== null && msg.room.me !== msg.room.host) disc?.jumped(null);
  const discOpen = disc?.open();
  // The player's own BIOS comes with the message; else the server's.
  const bios = msg.local?.bios ?? (await fetchBytes(`/api/bios/${encodeURIComponent(msg.biosId)}/data`));
  if (!bios) throw new Error("BIOS not found");
  await discOpen;
  const machine: Machine = msg.console === "ps2" ? (ps2 = await startPs2(msg, bios)) : (ps1 = await startPs1(msg, bios));
  if (gameId || localFiles) {
    // LibCrypt's data (the PlayStation's).
    const sbi = !ps1 ? null : localFiles ? msg.local?.sbi : gameId && msg.sbi ? await fetchSbi(gameId) : null;
    machine.insertDisc?.(
      msg.cue ?? undefined,
      msg.files.map((f) => f.name),
      Float64Array.from(msg.files.map((f) => f.size)),
      readFile,
      sbi ?? undefined,
    );
  }
  if (msg.singstar) ps2?.plugMicrophones(true);
  if (ps2 && msg.microphones) {
    microphones = new Ring(msg.microphones);
    microphoneRate = msg.microphoneRate;
  }
  // Codes from the start (a netplay room's, for everyone the same).
  if (msg.codes) applyCodes(machine, msg.codes);
  // A guest gets the host's memory cards with the game's state.
  const guest = msg.room !== null && msg.room.me !== msg.room.host;
  ownCards = !guest;
  cards = guest ? [null, null] : msg.cards;
  for (const slot of guest ? [] : MEMCARD_SLOTS) {
    // The browser's cards, for a visitor's disc from their computer (a
    // user's, with a save id, has the server's).
    if (msg.local && !msg.gameId) {
      machine.insertMemoryCard?.(slot, msg.local.cards[slot] ?? undefined);
      continue;
    }
    const id = cards[slot];
    const card = id !== null && id !== undefined ? await fetchBytes(cardUrl(id)) : null;
    if (id !== null && id !== undefined && !card) throw new Error(`memory card ${slot + 1} not found`);
    machine.insertMemoryCard?.(slot, card ?? undefined);
  }
  return machine;
}

async function startPs1(msg: StartMessage, bios: Uint8Array): Promise<Emulator> {
  ps1Memory = (await init()).memory;
  const made = new Emulator(bios);
  // The scaled picture drawn in another worker: on the GPU, where the
  // browser has WebGPU, else in software where there are cores to spare
  // (the canvas is then that worker's). Started now, while the disc and
  // the cards load.
  const onGpu = msg.webgpu && (await webgpu());
  if (onGpu || navigator.hardwareConcurrency >= 3) {
    drawerStarted = openDrawer(msg.canvas, onGpu).then(useDrawer);
    // Awaited by `start`, once the disc and cards are in (it fails there).
    drawerStarted.catch(() => {});
  }
  // The CPU's code compiled to WebAssembly as it runs (it runs exactly as
  // interpreted: netplay peers may differ); interpreted if this browser
  // will not make modules.
  try {
    made.setCompiler(true);
    compiled = "CPU compiled";
  } catch (e) {
    console.warn("The CPU's compiler is not available, interpreting:", e);
  }
  return made;
}

async function startPs2(msg: StartMessage, bios: Uint8Array): Promise<Ps2Emulator> {
  // Its own module, with the PlayStation's interface where they overlap.
  const module = await import("./wasm/texel_web_ps2.js");
  await module.default();
  ps2Gzip = module;
  // The GS on the GPU: in a worker of its own where there are cores to
  // spare (setting primitives up and drawing them take a sixth of the
  // emulation worker's time), else here.
  let onGpu: Ps2Emulator | null = null;
  if (msg.webgpu && (await webgpu())) {
    if (navigator.hardwareConcurrency >= 4) {
      try {
        gsClient = await GsClient.start(msg.canvas);
      } catch (e) {
        gsPaint = (e as { worker?: Worker }).worker ?? null;
        gpuFailed(e);
      }
    } else onGpu = await module.Ps2Emulator.withGpu(bios, msg.canvas, picturesCopied()).catch(gpuFailed);
  }
  gpu = onGpu;
  const made = onGpu ?? new module.Ps2Emulator(bios);
  if (gsClient) useGsClient(made, gsClient);
  // The EE's code compiled to WebAssembly as it runs; interpreted if this
  // browser will not make modules.
  try {
    // What runs most, compiled again in larger functions by a worker of its
    // own, where there are cores to spare (warm-worker.ts).
    if (navigator.hardwareConcurrency >= 4) {
      const warmer = new Warmer();
      module.setWarmer(warmer.compile);
      if (optimisesLate) module.setVuWarmer(warmer.optimise);
    }
    made.setCompiler(true);
    made.setVuCompiler(true);
    compiled = "EE and VUs compiled";
  } catch (e) {
    console.warn("The EE's and VUs' compilers are not available, interpreting:", e);
  }
  useVu1Worker(made, await loadVu1Worker(gsClient));
  return made;
}

/** A console played from cartridges; for the Game Boys, which one the
 * cartridge and the player say. */
async function startCartridge(msg: StartMessage): Promise<Machine> {
  const id = (gameId = msg.gameId);
  pageKeeps = !id;
  const file = msg.files[0];
  if (!msg.cartridge || !(msg.cartridge.rom || (id && file))) throw new Error("no cartridge");
  const [module, rom] = await Promise.all([
    cartridgeModule(msg.console as CartridgeConsole),
    // (Whole: a zipped one is unpacked by parts, the server wants them named.)
    msg.cartridge.rom ?? fetchRom(fileUrl(id!), file!.size),
  ]);
  if (!rom) throw new Error("the cartridge's file was not found");
  const { shades, boot } = msg.cartridge;
  const gameBoy = msg.console === "gb" || msg.console === "gbc";
  const color = gameBoy && (shades === "color" || module.isForColor?.(rom) === true);
  // (None to start a Super Game Boy by.)
  const bootId = msg.console === "gba" ? boot?.gba : !gameBoy || shades === "super" ? null : boot?.[color ? "gbc" : "gb"];
  const bios = (id: string) => fetchBytes(`/api/bios/${encodeURIComponent(id)}/data`);
  let start = bootId ? await bios(bootId) : null;
  // (The others of a room have it: one without would compute something else.)
  if (bootId && !start && msg.console === "gba") throw new Error("the console's own BIOS was not found");
  // A guest plays on the host's console: what it saved comes with its state.
  const guest = msg.room !== null && msg.room.me !== msg.room.host;
  const program = module.programNeeded?.(msg.console, rom);
  if (program) {
    const has = msg.cartridge.chips[program];
    // (So does the program of its cartridge's chip, for who may not read it.)
    start = (typeof has === "string" ? await bios(has).catch(() => null) : (has ?? null)) ?? (guest ? new Uint8Array() : null);
  }
  // (Not started without it when it cannot be read: a new one would take its
  // place.)
  const kept = guest ? null : id ? await fetchBytes(saveUrl(id)) : msg.cartridge.save;
  const made = new module.CartridgeEmulator(msg.console, rom, shades, start ?? undefined, file?.name ?? msg.cartridge.name);
  if (kept?.length) made.loadSave(kept);
  ownCards = !guest;
  post({ type: "senses", senses: made.senses.split(" ") });
  return made;
}

/** What draws now, for the page. */
const drawing = () => ({ renderer: renderer(), precise: preciseShown(), webgpu: gpu !== null || drawerGpu !== null || rdpGpu !== null });

/** How long each step of a change of the PS2's renderer may take (ms):
 * emulation waits meanwhile. */
const SWITCH_MS = 5_000;

/**
 * Draws on the GPU (`on`) or in software from now on, on `next` (a new
 * canvas: one has a single kind of context for good), while the game runs:
 * what the console computes does not change, so each member of a room
 * chooses for itself. What will draw starts first, then takes over between
 * two frames. Throws, nothing changed, when it cannot start.
 */
async function switchRenderer(on: boolean, next: OffscreenCanvas) {
  if (!emu) throw new Error("the game has not started yet");
  if (on && !(await webgpu())) throw new Error("this browser gives no graphics card to WebGPU");
  if (ps2) await switchPs2(ps2, on, next);
  else if (ps1) await switchPs1(ps1, on, next);
  else if (rdp) await switchN64(emu, on, next);
  else throw new Error("this console is not drawn with WebGPU");
  canvas = next;
  // At the resolution chosen: it was lowered for what drew before.
  behindFor = roomFor = holdUntil = 0;
  setAutoScale(chosenScale);
  // Now: when paused, no frame would follow.
  draw();
}

/** What was drawn comes back here from the one before, and goes to the next. */
async function switchN64(e: Machine, on: boolean, next: OffscreenCanvas) {
  const client = await inTime(RdpClient.start(next, on));
  if (on && client.gpu === null) {
    client.retire();
    throw new Error("drawing with WebGPU failed to start");
  }
  useRdp(e, client);
}

async function switchPs1(e: Emulator, on: boolean, next: OffscreenCanvas) {
  let opened: Drawer | null = null;
  if (on || navigator.hardwareConcurrency >= 3) {
    opened = await openDrawer(next, on);
    if (on && opened.gpu === null) {
      opened.worker.terminate();
      throw new Error("drawing with WebGPU failed to start");
    }
  }
  // The native VRAM back here, if the drawing worker has it: the next one
  // starts from it.
  if (deferred) e.setDrawingDeferred(undefined);
  deferred = false;
  if (vramLost) {
    opened?.worker.terminate();
    throw new Error("the game's VRAM was lost");
  }
  if (drawer) {
    drawer.onmessage = null;
    drawer.terminate();
  }
  // A save state waiting for its screenshot goes without.
  screenshotWanted?.(null);
  screenshotWanted = null;
  drawings = [];
  drawer = null;
  drawerGpu = null;
  painter = null;
  if (opened) useDrawer(opened);
  else painter = makePainter(next);
  e.setDrawingElsewhere(opened !== null);
  updateDeferral();
}

/** No frame runs until it is done: what starts loads through this worker,
 * and would take seconds behind frames drawn in software (a tenth of one
 * otherwise); and the GS must not move on while its memory is read back. */
async function switchPs2(e: Ps2Emulator, on: boolean, next: OffscreenCanvas) {
  held = true;
  let vu1Next: Vu1 | null = null;
  try {
    if (on) {
      const client = await inTime(
        GsClient.start(next).catch((err: unknown) => {
          (err as { worker?: Worker }).worker?.terminate();
          throw err;
        }),
      );
      vu1Next = await inTime(loadVu1Worker(client));
      useGsClient(e, client);
      painter = null;
      gsPaint?.terminate();
      gsPaint = null;
    } else {
      vu1Next = await inTime(loadVu1Worker(null));
      // Again if a room's state came in meanwhile.
      while (!e.drawHere(await inTime(e.readGs() as Promise<Uint8Array>)));
      gsClient?.retire();
      gsClient = null;
      gpu = null;
      painter = makePainter(next);
    }
    useVu1Worker(e, vu1Next);
  } catch (err) {
    vu1Next?.worker.terminate();
    throw err;
  } finally {
    held = false;
  }
}

/** `p`, or an error when it takes too long. */
function inTime<T>(p: Promise<T>): Promise<T> {
  const late = new Promise<never>((_, reject) => setTimeout(() => reject(new Error("the graphics card did not answer")), SWITCH_MS));
  return Promise.race([p, late]);
}

function schedule(ms: number) {
  clearTimeout(timer);
  timer = setTimeout(tick, ms);
}

/** Fast-forward runs frames for this long, then lets messages in. */
const FAST_SLICE_MS = 15;
/** How many times its speed a cartridge console goes at most: they could do
 * 15 and more, too fast to see where to stop. */
const FAST_MOST = 8;
/** When fast-forward may run its next frame. */
let fastAt = 0;

function frameInterval(): number {
  return 1000 / (emu?.isPal ? traits.palRate : traits.rate);
}

/** Applies cheat and patch codes (the PlayStation's: the others have
 * none): their settings first (CPU speed, RAM size), then the codes;
 * those refused are reported. */
function applyCodes(e: Machine, set: CodeSet | null) {
  if (!e.setCodes) return;
  e.setOverclock?.(set?.overclock ?? 100);
  e.setRamSize?.(set?.ramMiB ?? 2);
  // A code a block: its activation and name, then its lines.
  const text = (set?.codes ?? []).map((c) => `${c.activation}\t${c.name}\n${c.body}`).join("\n\n");
  const refused = e
    .setCodes(text)
    .split("\n")
    .filter(Boolean)
    .map((line) => {
      const [name = "", why = ""] = line.split("\t");
      return [name, why] as [string, string];
    });
  if (refused.length) post({ type: "codes-refused", refused });
}

/** Whether precise geometry can be shown: its triangles are recorded, for
 * the GPU or the drawing worker (the scaled picture drawn here, in
 * software, has no precise triangles). */
function preciseShown(): boolean {
  return gpu !== null || drawer !== null;
}

/** Goes back a step while asked to: by the page's button, or the left
 * shoulder, which such a console does not have. */
function rewound(e: Machine): boolean {
  const held = rewindAsked || local.buttons.some((b) => (b & traits.rewind) !== 0);
  if (!e.rewind || !traits.rewind || !held || inStep()) {
    if (rewinding) {
      // Forward again, from now.
      rewinding = false;
      nextFrameAt = statsAt = performance.now();
      frames = frameMsTotal = frameMsMax = 0;
    }
    return false;
  }
  rewinding = true;
  if (e.rewind()) draw();
  return true;
}

/** Runs frames as needed, paced by the audio queue when there is audio. */
function tick() {
  if (!emu || paused) return;
  try {
    if (rewound(emu)) {
      schedule(emu.rewindPause ?? 33);
      return;
    }
    const now = performance.now();
    let ran = 0;
    if (fast && !inStep()) {
      // As many frames as fit in a slice of time, then the page's turn.
      const each = emu.senses === undefined ? 0 : frameInterval() / FAST_MOST;
      // (No catching up what a slow moment lost.)
      fastAt = Math.max(fastAt, now - 2 * FAST_SLICE_MS);
      while (performance.now() - now < FAST_SLICE_MS && fastAt <= now && advance()) {
        fastAt += each;
        ran++;
      }
    } else if (ring && audioRunning) {
      // Keep the audio queue filled; the audio clock paces emulation. A
      // frame a tick, each shown (the next tick is 4 ms away); several, of
      // which only the last is shown, only to catch up when the queue runs
      // low.
      const most = ring.available() < AUDIO_TARGET / 2 ? 4 : 1;
      while (ring.available() < AUDIO_TARGET && ran < most && advance()) ran++;
    } else {
      while (now >= nextFrameAt && ran < 4 && advance()) {
        nextFrameAt += frameInterval();
        ran++;
      }
      if (now - nextFrameAt > 250) nextFrameAt = now;
    }
    // Behind the room (the tab was hidden, or just joined): catch up.
    while (net && net.behind > 0 && ran < 12 && advance()) ran++;
    if (ran > 0) {
      draw();
      // (`frames` counts the second's frames, for the stats: a clock here.)
      if (now - cardsCheckedAt >= CARDS_EVERY_MS) {
        cardsCheckedAt = now;
        void saveMemoryCards();
      }
    }
    if (now - statsAt >= 1000) {
      post({
        type: "stats",
        fps: (frames * 1000) / (now - statsAt),
        width: emu.frameWidth,
        height: emu.frameHeight,
        pal: emu.isPal,
        frameMs: frames > 0 ? frameMsTotal / frames : 0,
        frameMsMax,
      });
      frames = 0;
      frameMsTotal = 0;
      frameMsMax = 0;
      statsAt = now;
      adaptScale();
    }
  } catch (e) {
    post({ type: "error", message: String(e) });
    paused = true;
    return;
  }
  if (fast && !inStep()) schedule(Math.max(0, fastAt - performance.now()));
  else schedule(ring && audioRunning ? 4 : Math.max(0, nextFrameAt - performance.now()));
}

/** Runs the next frame, unless netplay waits for the other side's input. */
function advance(): boolean {
  if (held) return false;
  if (net && !net.ended) linkInRoom(net);
  // The GS worker, or the graphics card, behind: its frames shown first (it
  // would pile up work, and the picture lag behind the controllers). In a
  // room too: the others wait for this member as for one slow to emulate.
  if (gsClient?.behind || rdp?.behind) return false;
  if (net?.lockstep) {
    if (net.step()) return true;
    if (!net.idled) return false;
    idleFrame();
    return true;
  }
  if (net?.waiting) return false;
  for (let port = 0; port < ports(); port++) {
    const a = local.axes[port]!;
    emu?.setButtons(port, local.buttons[port]!);
    emu?.setAxes?.(port, a[0], a[1], a[2], a[3]);
  }
  runFrame();
  return true;
}

/** The controllers there are: one for each console linked; or as many as the
 * game takes. */
const ports = () => (linkedTold || emu?.senses?.includes("pads") ? PORTS : 2);

/** Last reported controller state, per port. */
const padState = Array.from({ length: PORTS }, () => "");

function reportPads() {
  if (!emu) return;
  for (let port = 0; port < ports(); port++) {
    const analog = emu.isAnalog?.(port) ?? false;
    const rumble = emu.rumble?.(port) ?? 0;
    const key = `${analog}:${rumble}`;
    if (key === padState[port]) continue;
    padState[port] = key;
    post({ type: "pad", port, analog, small: (rumble >> 8) / 255, large: (rumble & 0xff) / 255 });
  }
}

function runFrame() {
  if (!emu) return;
  const started = performance.now();
  emu.runFrame();
  // (What the game reads next would be wrong.)
  if (rdp && emu.drawingLost) throw new Error("the drawing worker does not answer");
  const waited = disc?.waitedMs ?? 0;
  if (disc) disc.waitedMs = 0;
  const took = Math.max(0, performance.now() - started - waited) + spentMs;
  spentMs = 0;
  emuMs = emuMs * 0.9 + took * 0.1;
  frameMsTotal += took;
  frameMsMax = Math.max(frameMsMax, took);
  reportPads();
  const print = emu.takePrint?.();
  if (print) post({ type: "print", lines: print });
  frames++;
  // Alone, the microphones go to the console here; in a room, with the
  // inputs (`takeSound`), for every member's console the same.
  if (microphones && !inStep()) {
    const sung = microphones.drain();
    if (sung.length) ps2?.microphoneSamples(microphoneRate, sung);
  }
  const samples = emu.takeAudio();
  // Without audio playing, samples would pile up: drop them; so does
  // fast-forward (sound at several times its speed only crackles).
  if (ring && audioRunning && !fast && ring.available() + samples.length / 2 < RING_FRAMES) ring.push(samples);
  lastSamples = samples;
}

/** The last frame's sound, for a frame let go by. */
let lastSamples: Int16Array | null = null;

/** A frame netplay lets go by (this member runs ahead of the players): no
 * emulation, but a frame's time all the same. Paced by the timer, the
 * caller moves on a frame; paced by the audio queue, a frame of sound goes
 * in (the last one again: a gap of silence would click). */
function idleFrame() {
  if (ring && audioRunning && !fast && lastSamples && ring.available() + lastSamples.length / 2 < RING_FRAMES) ring.push(lastSamples);
}

/**
 * Draws the last frame. The canvas has the size it has on screen, in device
 * pixels, so the browser does no scaling of its own: the scaling mode is
 * ours (CSS `image-rendering` is not reliably applied to canvases drawn
 * from a worker).
 */
function draw() {
  const hidden = net?.hiddenHalf ?? null;
  // The GS worker sizes its canvas itself.
  if (gsClient) {
    gsClient.present(viewport.width, viewport.height, smooth, hidden);
    return;
  }
  if (rdp) {
    rdp.present(viewport, smooth, hidden);
    return;
  }
  if (gsPaint && emu) {
    const pixels = emu.frame() as Uint8ClampedArray<ArrayBuffer>;
    const m: ToGs = { type: "paint", pixels: pixels.buffer, width: emu.frameWidth, height: emu.frameHeight, viewport, smooth, hidden };
    gsPaint.postMessage(m, [pixels.buffer]);
    return;
  }
  if (gpu && canvas) {
    if (canvas.width !== viewport.width || canvas.height !== viewport.height) {
      canvas.width = viewport.width;
      canvas.height = viewport.height;
    }
    gpu.present(viewport.width, viewport.height, smooth, hidden ? HIDDEN_CODES[hidden] : 0);
    return;
  }
  if (!emu) return;
  if (drawer && ps1) {
    drawings.push(ps1.takeDrawing().buffer as ArrayBuffer);
    sendDrawings();
    return;
  }
  if (!painter) return;
  if (traits.pixel && (emu.frameWidth !== shownSize[0] || emu.frameHeight !== shownSize[1])) {
    shownSize = [emu.frameWidth, emu.frameHeight];
    post({ type: "size", width: emu.frameWidth * traits.pixel, height: emu.frameHeight });
  }
  // The PlayStation's 15-bit picture, unconverted, where the painter takes
  // it (WebGL); else RGBA (the PS2's pictures, 24-bit ones, a 2D canvas).
  const layout = painter.takes15 && ps1Memory ? ps1?.picture() : undefined;
  if (layout && ps1Memory) painter.paint15(ps1Memory.buffer, layout, viewport, smooth, hidden);
  else painter.paint(emu.frame() as Uint8ClampedArray<ArrayBuffer>, emu.frameWidth, emu.frameHeight, viewport, smooth, hidden);
}

/** The light gun, where the page's pointer is. (Not in a room: the others
 * would not know.) */
function aim(at: GunAim | null) {
  if (!emu?.setGun || !canvas) return;
  if (!at || net) return emu.setGun(-1, 0, false, false);
  const [w, h, left, top, width, height] = beamDots(emu, canvas);
  const x = Math.floor(((at.x * canvas.width - left) / width) * w);
  const y = Math.floor(((at.y * canvas.height - top) / height) * h);
  const on = x >= 0 && x < w && y >= 0 && y < h;
  emu.setGun(on ? x : 0, on ? y : 255, at.trigger, at.second);
}

/** The picture's size in the dots the beam draws (finer pictures have
 * several in each), and its place on the canvas. */
function beamDots(e: Machine, on: OffscreenCanvas): [number, number, number, number, number, number] {
  const [w, h] = [e.frameWidth, e.frameHeight];
  return [w / Math.ceil(w / 256), h / Math.ceil(h / 256), ...placed(on, w, h, traits.pixel, smooth)];
}

/** What the console's own mouse moved, less than a dot. */
let moved: [number, number] = [0, 0];

/** The console's own mouse: its pointer goes as far as the hand's. */
function moveMouse(right: number, down: number, buttons: [boolean, boolean]) {
  if (!emu?.moveMouse || !canvas || net) return;
  const [w, h, , , width, height] = beamDots(emu, canvas);
  moved = [moved[0] + (right * w) / width, moved[1] + (down * h) / height];
  const dots = moved.map(Math.trunc) as [number, number];
  moved = [moved[0] - dots[0], moved[1] - dots[1]];
  emu.moveMouse(dots[0], dots[1], ...buttons);
}

/** The picture's size the page knows (a cartridge's console). */
let shownSize = [0, 0];

async function compress(data: Uint8Array, format: "gzip", decompress = false): Promise<Uint8Array> {
  const stream = new Blob([data as Uint8Array<ArrayBuffer>])
    .stream()
    .pipeThrough(decompress ? new DecompressionStream(format) : new CompressionStream(format));
  return new Uint8Array(await new Response(stream).arrayBuffer());
}

function stateUrl(slot: number, suffix = ""): string {
  return `/api/games/${encodeURIComponent(gameId ?? "")}/states/${slot}${suffix}`;
}

/** Sends the drawing worker what was recorded, when it is ready for it. */
function sendDrawings(screenshot = false) {
  if (!drawer || !drawerReady) return;
  drawerReady = false;
  const sent = drawings;
  drawings = [];
  const msg: ToDrawer = { type: "draw", drawings: sent, viewport, smooth, hidden: net?.hiddenHalf ?? null, screenshot };
  drawer.postMessage(msg, sent);
}

/** A drawing worker, ready; `gpu`: on the GPU, the adapter's name. */
interface Drawer {
  worker: Worker;
  gpu: string | null;
}

/** Starts a drawing worker, given the canvas (on the GPU: `gpu`, if it
 * can). */
async function openDrawer(canvas: OffscreenCanvas, gpu: boolean): Promise<Drawer> {
  const worker = new Worker(new URL("./draw-worker.ts", import.meta.url), { type: "module" });
  const first = new Promise<FromDrawer>((resolve) => (worker.onmessage = (e: MessageEvent<FromDrawer>) => resolve(e.data)));
  worker.postMessage({ type: "start", canvas, gpu } satisfies ToDrawer, [canvas]);
  const ready = await first;
  if (ready.type === "error") {
    worker.terminate();
    throw new Error(`the drawing worker did not start: ${ready.message}`);
  }
  return { worker, gpu: ready.type === "ready" ? ready.gpu : null };
}

/** The scaled picture is drawn in `next` from now on. */
function useDrawer({ worker, gpu }: Drawer) {
  drawerGpu = gpu;
  worker.onmessage = (e: MessageEvent<FromDrawer>) => fromDrawer(e.data);
  drawer = worker;
  drawerReady = true;
}

function fromDrawer(msg: FromDrawer) {
  if (msg.type === "ready") return;
  if (msg.type === "error") {
    post({ type: "error", message: msg.message });
    return;
  }
  drawerReady = true;
  updateDeferral();
  if (msg.ms > 0) drawMs = drawMs * 0.9 + msg.ms * 0.1;
  if (screenshotWanted) {
    screenshotWanted(msg.screenshot);
    screenshotWanted = null;
  }
  // What was recorded meanwhile goes at once.
  if (drawings.length > 0) sendDrawings();
}

/**
 * Deferred drawing: with a drawing worker, the native resolution is drawn
 * there too, not here (where only the pixels primitives cover are counted,
 * for the GPU's timing): a quarter of a heavy frame's emulation. When the
 * core reads VRAM (the game, a save state), it fetches it from there
 * (`fetchVram`). Not in netplay rooms: rollback keeps the machine every
 * frame (back on once the room is left: a host plays on). Once the drawing
 * worker is up (it answers fetches from then on).
 */
function updateDeferral() {
  const want = drawer !== null && (net === null || net.ended) && typeof SharedArrayBuffer !== "undefined" && scope.crossOriginIsolated;
  if (!ps1 || want === deferred) return;
  if (want) vramShared ??= new SharedArrayBuffer(8 + 2 * VRAM_PIXELS);
  ps1.setDrawingDeferred(want ? fetchVram : undefined);
  deferred = want;
}

/**
 * The native VRAM, from the drawing worker, for the core (synchronously: it
 * reads it in the middle of an instruction): what was recorded and not sent
 * yet goes first, then `commands` (recorded since); this worker waits for
 * the answer.
 */
function fetchVram(commands: Uint8Array): Uint16Array {
  if (!drawer || !vramShared) throw new Error("no drawing worker to fetch VRAM from");
  const flag = new Int32Array(vramShared, 0, 1);
  Atomics.store(flag, 0, 0);
  const sent = drawings;
  drawings = [];
  const buffer = commands.buffer as ArrayBuffer;
  drawer.postMessage({ type: "vram", drawings: sent, commands: buffer, shared: vramShared } satisfies ToDrawer, [...sent, buffer]);
  const waited = Atomics.wait(flag, 0, 0, 10_000);
  if (waited === "timed-out" || Atomics.load(flag, 0) !== 1) {
    // The core's VRAM is stale from here: the game stops (at the end of
    // this frame), and no state is saved from it.
    vramLost = true;
    paused = true;
    const message = "the drawing worker did not give VRAM back: the game stopped";
    post({ type: "error", message });
    throw new Error(message);
  }
  return new Uint16Array(vramShared, 8, VRAM_PIXELS).slice();
}

/** The picture now, as PNG (for a save state's screenshot). */
async function screenshot(): Promise<Blob | null> {
  if (drawer) {
    const shot = new Promise<Blob | null>((resolve) => (screenshotWanted = resolve));
    // When the drawing worker is busy, the next round asks for it.
    if (drawerReady) sendDrawings(true);
    else drawings.push(new ArrayBuffer(0));
    return shot;
  }
  if (rdp) return rdp.screenshot();
  return painter ? painter.screenshot() : null;
}

/** Each second: lowers the resolution while emulation (or drawing) lags
 * behind the console's pace, and raises it back, up to the one chosen,
 * once there is clearly room for it. */
function adaptScale() {
  if (!emu?.setResolutionScale || gpu || drawerGpu !== null || fast || paused) return;
  const budget = 1000 / (emu.isPal ? 50 : 60);
  const behind = emuMs > 0.9 * budget || drawMs > budget;
  behindFor = behind ? behindFor + 1 : 0;
  const now = performance.now();
  if (behindFor >= 2 && autoScale > 1 && now >= holdUntil) {
    setAutoScale(autoScale - 1);
    holdUntil = now + 5000;
    return;
  }
  // The next resolution's cost, guessed: drawing grows with its pixels;
  // emulation does not when drawing is elsewhere.
  const growth = ((autoScale + 1) / autoScale) ** 2;
  const next = drawer ? Math.max(emuMs, drawMs * growth) : emuMs * growth;
  roomFor = autoScale < chosenScale && next < 0.6 * budget ? roomFor + 1 : 0;
  if (roomFor >= 10 && now >= holdUntil) {
    setAutoScale(autoScale + 1);
    roomFor = 0;
    holdUntil = now + 15000;
  }
}

function setAutoScale(scale: number) {
  autoScale = scale;
  emu?.setResolutionScale?.(scale);
  emuMs = 0;
  drawMs = 0;
  post({ type: "auto-scale", scale, chosen: chosenScale });
}

async function saveState(slot: number) {
  if (!emu || (!gameId && !pageKeeps)) return;
  // Taken between frames, so the state and the screenshot match.
  const state = await emu.saveState();
  if (vramLost) throw new Error("not saved: the drawing worker lost the game's VRAM");
  const shot = await screenshot();
  const body = await compress(state, "gzip");
  if (pageKeeps) {
    scope.postMessage({ type: "local-state", slot, state: body, shot } satisfies FromWorker, [body.buffer]);
    return;
  }
  const resp = await fetch(`${stateUrl(slot)}?bios=${encodeURIComponent(biosId)}`, {
    method: "PUT",
    body: body as Uint8Array<ArrayBuffer>,
  });
  if (!resp.ok) throw new Error(`saving the state: HTTP ${resp.status} ${await resp.text()}`);
  if (shot) await fetch(stateUrl(slot, "/screenshot"), { method: "PUT", body: shot });
  post({ type: "state-saved", slot });
}

async function loadState(slot: number, data?: Uint8Array) {
  if (!emu || (!gameId && !pageKeeps)) return;
  let packed = data;
  if (!packed) {
    if (pageKeeps) throw new Error(`slot ${slot} is empty`);
    const resp = await fetch(stateUrl(slot), { cache: "no-store" });
    if (!resp.ok) throw new Error(resp.status === 404 ? `slot ${slot} is empty` : `loading the state: HTTP ${resp.status}`);
    packed = new Uint8Array(await resp.arrayBuffer());
  }
  const state = await compress(packed, "gzip", true);
  emu.loadState(state);
  disc?.jumped(null);
  draw();
  post({ type: "state-loaded", slot });
}

/** Uploads, one after the other (an older one must not land last), and
 * cards whose upload failed, to send again. */
let uploads: Promise<void> = Promise.resolve();
const unsaved: (Uint8Array | null)[] = [null, null];

/** Sends the memory cards (or the cartridge's memory) the game wrote since to
 * the server, a cartridge's once written whole unless `now`; resolves
 * once every upload asked for so far is done. */
function saveMemoryCards(now = false): Promise<void> {
  uploads = uploads.then(() => uploadCards(now));
  return uploads;
}

const saveUrl = (id: string) => `/api/games/${encodeURIComponent(id)}/save`;

/** Where a cartridge's memory is kept: under a game on the server, or by the
 * page (`of`: the linked console's id, 0 for the first). */
interface Keeper {
  of: number;
  byPage: boolean;
  id: string | null;
}

/** Those to send, and to send again: the last one of each. */
const unsavedCartridges = new Map<string, { keeper: Keeper; data: Uint8Array }>();

function keepCartridge(e: Machine, now: boolean, which: number, keeper: Keeper) {
  const data = e.takeSave?.(now, which);
  if (data) unsavedCartridges.set(keeper.byPage ? `#${keeper.of}` : keeper.id!, { keeper, data });
}

/** The linked consoles' cartridges that are this player's. */
function keepOthers(e: Machine, now: boolean) {
  linkedNow().forEach((id, k) => {
    const o = others.get(id)?.console;
    if (o?.mine && o.kept) keepCartridge(e, now, k + 1, { of: id, byPage: !o.saveId, id: o.saveId });
  });
}

async function uploadCartridge(e: Machine, now: boolean) {
  if (ownCards && (pageKeeps || gameId)) keepCartridge(e, now, 0, { of: 0, byPage: pageKeeps, id: gameId });
  keepOthers(e, now);
  for (const [key, kept] of [...unsavedCartridges]) {
    const { keeper, data } = kept;
    if (keeper.byPage) {
      unsavedCartridges.delete(key);
      scope.postMessage({ type: "cartridge-written", data, of: keeper.of } satisfies FromWorker, [data.buffer]);
      post({ type: "cartridge-saved" });
      continue;
    }
    let failed: string | null = null;
    try {
      const resp = await fetch(saveUrl(keeper.id!), { method: "PUT", body: data as Uint8Array<ArrayBuffer> });
      if (!resp.ok) failed = `HTTP ${resp.status}`;
    } catch (err) {
      failed = String(err);
    }
    if (failed) {
      post({ type: "error", message: `saving the cartridge: ${failed} (tried again soon)` });
      continue;
    }
    if (unsavedCartridges.get(key) === kept) unsavedCartridges.delete(key);
    post({ type: "cartridge-saved" });
  }
}

async function uploadCards(now: boolean) {
  if (!emu) return;
  await uploadCartridge(emu, now);
  // The cards' owner keeps the saves: a guest's cards are copies.
  if (!ownCards) return;
  for (const slot of MEMCARD_SLOTS) {
    if (pageKeeps) {
      const data = emu.takeWrittenMemoryCard?.(slot);
      if (data && localKept[slot]) {
        scope.postMessage({ type: "card-written", slot, data } satisfies FromWorker, [data.buffer]);
        post({ type: "saved", slot });
      }
      continue;
    }
    const data = emu.takeWrittenMemoryCard?.(slot) ?? unsaved[slot];
    const id = cards[slot];
    // A blank card is not kept.
    if (!data || id === null || id === undefined) continue;
    let status: number | string;
    try {
      const resp = await fetch(cardUrl(id), {
        method: "PUT",
        body: data as Uint8Array<ArrayBuffer>,
      });
      status = resp.ok ? 0 : `HTTP ${resp.status}`;
    } catch (e) {
      status = String(e);
    }
    unsaved[slot] = status === 0 ? null : data;
    if (status === 0) post({ type: "saved", slot });
    else post({ type: "error", message: `saving memory card ${slot + 1}: ${status} (tried again soon)` });
  }
}

scope.onmessage = (e: MessageEvent<ToWorker>) => {
  const msg = e.data;
  switch (msg.type) {
    case "start":
      start(msg).catch((err: unknown) => post({ type: "error", message: String(err) }));
      break;
    case "buttons":
      local.buttons = msg.ports;
      if (net) net.input = { ...net.input, buttons: msg.ports[0]! };
      break;
    case "axes":
      local.axes = msg.ports;
      if (net) net.input = { ...net.input, axes: msg.ports[0]! };
      break;
    case "analog-button":
      if (net?.lockstep || net?.waiting) net.pressAnalog();
      else {
        emu?.pressAnalogButton?.(msg.port);
        reportPads();
      }
      break;
    case "net-attach":
      // Before the emulator is ready: once it is.
      if (emu) joinRoom(msg.room);
      else pendingRoom = msg.room;
      break;
    case "net-in":
      if (net) net.receive(msg.data);
      else netQueue.push(msg.data);
      break;
    case "net-ports":
      net?.setPorts(msg.ports);
      break;
    case "net-view":
      net?.setView(msg.view);
      break;
    case "net-leave":
      net?.close();
      break;
    case "audio":
      audioRunning = msg.running;
      // Switching to the timer: start counting from now.
      nextFrameAt = performance.now();
      break;
    case "codes":
      // Before the emulator is ready: once it is.
      if (emu) applyCodes(emu, msg.set);
      else pendingCodes = msg.set;
      break;
    case "precise":
      emu?.setPreciseGeometry?.(msg.on && preciseShown());
      break;
    case "widescreen":
      emu?.setWidescreen?.(msg.on);
      break;
    case "fast":
      fast = msg.on;
      // Back to real time from now.
      nextFrameAt = performance.now();
      schedule(0);
      break;
    case "pause":
      // Not after a lost VRAM (see `fetchVram`): what runs on is wrong.
      paused = msg.paused || vramLost;
      if (paused) void saveMemoryCards(true);
      else schedule(0);
      break;
    case "stop":
      // The player goes: once the memory cards are saved.
      paused = true;
      net?.close();
      void Promise.allSettled([saveMemoryCards(true), disc?.close()]).then(() => post({ type: "stopped" }));
      break;
    case "reset":
      if (net && !net.ended && emu?.resetFirst) {
        if (net.isHost) net.change((m) => m.resetFirst!());
        break;
      }
      emu?.reset();
      disc?.jumped(START);
      break;
    case "rewind":
      rewindAsked = msg.on;
      break;
    case "look":
      emu?.setLook?.(msg.look);
      draw();
      break;
    case "link":
      link(msg.console).catch((err: unknown) => tellLinked(err instanceof Error ? err.message : String(err)));
      break;
    case "unlink":
      unlink(msg.id);
      break;
    case "seen":
      emu?.setView?.(msg.view);
      break;
    case "light":
      emu?.setLight?.(msg.light);
      break;
    case "gun":
      aim(msg.aim);
      break;
    case "point-with":
      emu?.pointWith?.(net ? "" : (msg.pointer ?? ""));
      break;
    case "mouse":
      moveMouse(msg.right, msg.down, msg.buttons);
      break;
    case "cards": {
      let error: string | null = null;
      const show = (m: Machine) => {
        try {
          m.showCards!(msg.file);
        } catch (err) {
          error = err instanceof Error ? err.message : String(err);
        }
      };
      if (!emu?.showCards) break;
      if (!net || net.ended) show(emu);
      else if (net.isHost) net.change(show);
      post({ type: "cards-taken", name: msg.name, error });
      break;
    }
    case "wireless":
      if (!net || net.ended) emu?.setWireless?.(msg.on);
      else if (net.isHost) net.change((m) => m.setWireless?.(msg.on));
      tellLinked();
      break;
    case "printer":
      emu?.plugPrinter?.(msg.on);
      break;
    case "pak":
      emu?.setPak?.(msg.port, msg.pak);
      break;
    case "save-state":
      saveState(msg.slot).catch((err: unknown) => post({ type: "error", message: String(err) }));
      break;
    case "load-state":
      loadState(msg.slot, msg.data).catch((err: unknown) => post({ type: "error", message: String(err) }));
      break;
    case "swap":
      if (!emu?.openLid) break;
      void saveMemoryCards();
      emu.openLid();
      void disc?.close();
      disc = serverDisc(msg.gameId, msg.files);
      // Games poll the lid: leave it open a moment, like a person would.
      void Promise.all([
        msg.sbi ? fetchSbi(msg.gameId) : Promise.resolve(null),
        disc.open(),
        new Promise((resolve) => setTimeout(resolve, 1500)),
      ]).then(([sbi]) => {
        if (!emu) return;
        gameId = msg.gameId;
        emu.insertDisc?.(
          msg.cue ?? undefined,
          msg.files.map((f) => f.name),
          Float64Array.from(msg.files.map((f) => f.size)),
          readFile,
          sbi ?? undefined,
        );
        post({ type: "swapped", gameId: msg.gameId });
      });
      break;
    case "keep-disc":
      void disc?.keep(msg.on);
      break;
    case "viewport":
      viewport = { width: Math.max(1, msg.width), height: Math.max(1, msg.height) };
      // Redraw now: when paused, no frame would follow.
      draw();
      break;
    case "scale":
      chosenScale = autoScale = msg.scale;
      holdUntil = 0;
      emu?.setResolutionScale?.(msg.scale);
      post({ type: "auto-scale", scale: msg.scale, chosen: msg.scale });
      break;
    case "webgpu":
      switchRenderer(msg.on, msg.canvas).then(
        () => post({ type: "renderer", ...drawing() }),
        (err: unknown) => {
          console.warn("The renderer stays as it was:", err);
          post({ type: "renderer", ...drawing(), error: err instanceof Error ? err.message : String(err) });
        },
      );
      break;
    case "smooth":
      smooth = msg.smooth;
      draw();
      break;
  }
};
