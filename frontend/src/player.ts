// The player: owns the emulator worker, the canvas, audio and input.

import { api, type CartridgeConsole, type Console, type DiscConsole, type GameDetail } from "./api";
import { createRing } from "./audio";
import { TRAITS } from "./consoles";
import workletUrl from "./audio-worklet.ts?worker&url";
import { record, recordGame, recordGameEnd, recordLog, recordNet, recordStats } from "./diagnostics";
import type { DiscKept } from "./disc-reader";
import { h } from "./dom";
import { Input } from "./input";
import type { Seat } from "./seats";
import type { DiscFiles } from "./local-disc";
import { Mouse } from "./mouse";
import { PORTS } from "./protocol";
import type { CartridgeStart, CodeSet, FromWorker, LocalStart, NetStatus, OtherConsole, Pak, Ports, Pointer, RoomSnapshot, Shades, Slots, SplitView, StartMessage, ToWorker } from "./protocol";
import { keepScreenOn } from "./wake";
import { checkUpdated } from "./updated";

export interface Callbacks {
  onStatus: (s: string) => void;
  /** A save state slot was written. */
  onStateSaved?: (slot: number) => void;
  onPause: (paused: boolean) => void;
  /** The analog mode of the controller played with here changed (by the
   * user or the game). */
  onAnalog: (analog: boolean) => void;
  /** Running, or drawn otherwise since (`setWebgpu`): on the GPU or not;
   * `precise`: precise geometry can be shown. */
  onDrawing: (webgpu: boolean, precise: boolean) => void;
  /** What is kept of the server's disc on this computer changed. */
  onDiscKept?: (kept: DiscKept) => void;
  /** Codes the emulator refused, and why. */
  onCodesRefused?: (refused: [string, string][]) => void;
  /** The room's game, as this player runs it. */
  onNet?: (status: NetStatus) => void;
  /** A message for the room. */
  /** A message for the room; `datagram`: for its datagram session. */
  onNetOut?: (data: string | Uint8Array, datagram: boolean) => void;
  /** A disc from the player's computer: a save state to keep (gzipped)
   * with its screenshot; resolves once kept. */
  onLocalState?: (slot: number, state: Uint8Array, shot: Blob | null) => Promise<void>;
  /** A disc from the player's computer: a memory card the game wrote. */
  onCardWritten?: (slot: number, data: Uint8Array) => void;
  /** A cartridge from the player's computer: what the game saved in it. */
  onCartridgeWritten?: (data: Uint8Array, of: number) => void;
  /** What the cartridge and its console have (see `senses` in
   * crates/web-cartridge). */
  onSenses?: (senses: string[]) => void;
  /** The consoles linked now, from the second on; or why one cannot be. */
  onLinked?: (ids: number[], error: string | null, wireless: boolean, cards: boolean) => void;
  /** A file of cards was taken, or why not. */
  onCards?: (name: string, error: string | null) => void;
  /** Paper came out of the printer (160 dots a line, 0 to 3). */
  onPrint?: (lines: Uint8Array) => void;
}

const SMOOTH_KEY = "texel.smooth";
const PRECISE_KEY = "texel.precise";
const WIDESCREEN_KEY = "texel.widescreen";
const WEBGPU_KEY = "texel.webgpu";

/** A remembered on/off setting (`fallback` when none, or no storage). */
export function loadFlag(key: string, fallback: boolean): boolean {
  try {
    const v = localStorage.getItem(key);
    return v === null ? fallback : v === "1";
  } catch {
    return fallback;
  }
}

export function saveFlag(key: string, on: boolean) {
  try {
    localStorage.setItem(key, on ? "1" : "0");
  } catch {
    // Private mode: not remembered.
  }
}
/** Whether games start drawing on the GPU, where this browser has WebGPU
 * (on by default): in this browser, a property of the device (its driver
 * may draw wrongly). A game's own button changes it for that session
 * (`Player.setWebgpu`). */
export function webgpuAllowed(): boolean {
  return loadFlag(WEBGPU_KEY, true);
}

export function setWebgpuAllowed(on: boolean) {
  saveFlag(WEBGPU_KEY, on);
}

/** How long a stopped worker may take to save memory cards. */
const STOP_TIMEOUT_MS = 10_000;
/** Largest canvas side, in device pixels (a 4K screen is 3840 wide). */
const MAX_CANVAS = 4096;
const SCALE_KEY = "texel.scale";

function loadScale(): number {
  try {
    const v = Number(localStorage.getItem(SCALE_KEY));
    return v >= 1 && v <= 4 ? v : 1;
  } catch {
    return 1;
  }
}

/** Smooth scaling, as last chosen. */
export function smoothChosen(): boolean {
  try {
    return localStorage.getItem(SMOOTH_KEY) === "1";
  } catch {
    return false;
  }
}

export class Player {
  private readonly worker: Worker;
  /** The mouse, as the right stick. */
  readonly mouse: Mouse;
  readonly input: Input;
  private audio: AudioContext | null = null;
  /** The microphones SingStar's adapter records (the first player's, the
   * second's), once allowed, and what records them. */
  private microphones: (MediaStream | null)[] = [null, null];
  private recorder: AudioWorkletNode | null = null;
  private micSources: MediaStreamAudioSourceNode[] = [];
  private raf = 0;
  private lastButtons = "";
  /** Game input is suspended while a gamepad is being set up. */
  inputSuspended = false;
  private lastAxes = "";
  private analogShown = false;
  private homeHeld = Array.from({ length: PORTS }, () => false);
  private analog = Array.from({ length: PORTS }, () => false);
  /** The port played on from here: in a room, not always the first. */
  private mine = 0;
  /** One player, with all there is here. */
  single = false;
  /** In a room: the ports held here (they rumble). */
  private holds: boolean[] = [];
  /** Over the picture while the mouse is to be captured. */
  private readonly mouseOver = h("div.mouse-over", { hidden: true }, "Click the picture to play with the mouse. Escape lets it go.");
  /** Rumble, re-sent periodically: gamepad effects have a duration. */
  private rumble: [number, number][] = Array.from({ length: PORTS }, () => [0, 0]);
  private rumbleAt = 0;
  private paused = false;
  /** Over the picture while paused: how to resume, and a click does. */
  private readonly pausedOver: HTMLButtonElement;
  /** A gamepad came or dropped out: said over the picture for a while. */
  private readonly padNote = h("div.pad-note", { role: "status" });
  private padNoteTimer = 0;
  /** Over the picture while the game waits for the server to give its
   * disc: why, and since when. */
  private readonly waitingOver = h("div.paused-over.waiting-over", { role: "status", hidden: true });
  private waitingSince = 0;
  /** Gamepad buttons held at the last look, while paused. */
  private padsHeld: number[] | null = null;
  /** Resumed by a gamepad button: the game gets the gamepads once they are
   * released. */
  private padsUntilReleased = false;
  /** Fast-forward is on. */
  fast = false;
  private pal = false;
  /** The GPU drawing the PS2's GS, or null in software. */
  private renderer: string | null = null;
  /** A change of renderer under way: the canvas for the new one, and what
   * to call once it is done. */
  private switching: { canvas: HTMLCanvasElement; done: (error: string | null) => void } | null = null;
  /** Shown in the status while the resolution is lowered automatically. */
  private autoNote = "";
  private resize: ResizeObserver | null = null;
  /** Smooth (bilinear) scaling, rather than sharp pixels. */
  smooth = smoothChosen();
  /** PlayStation enhancements, off unless chosen: precise geometry (it
   * only changes the picture), widescreen (it changes the game). */
  precise = loadFlag(PRECISE_KEY, false);
  widescreen = loadFlag(WIDESCREEN_KEY, false);
  /** Internal resolution multiplier. */
  scale = loadScale();

  constructor(
    private readonly screen: HTMLElement,
    private readonly cb: Callbacks,
  ) {
    this.worker = new Worker(new URL("./worker.ts", import.meta.url), { type: "module" });
    this.worker.onmessage = (e: MessageEvent<FromWorker>) => this.onMessage(e.data);
    this.worker.onerror = (e) => {
      // (Nothing is said of a worker whose file could not be loaded.)
      const message = e.message || "the emulator could not be loaded";
      cb.onStatus(`Error: ${message}`);
      recordLog("error", "worker", message);
      void checkUpdated();
    };
    document.addEventListener("visibilitychange", this.onVisibility);
    this.mouse = new Mouse(screen);
    this.mouse.onCapture = () => this.showMouse();
    this.input = new Input(this.mouse);
    this.input.paused = () => this.paused && !this.inputSuspended;
    this.input.onResume = () => this.togglePause();
    this.input.seats.onChange = (pad, seat, here) => this.showPadNote(pad, seat, here);
    const over = document.createElement("button");
    over.className = "paused-over";
    over.hidden = true;
    const title = document.createElement("strong");
    title.textContent = "Paused";
    const how = document.createElement("span");
    how.textContent = "Press a key or a controller button, or click, to resume";
    over.append(title, how);
    over.addEventListener("click", () => {
      if (this.paused) this.togglePause();
    });
    this.pausedOver = over;
  }

  private send(msg: ToWorker, transfer: Transferable[] = []) {
    this.worker.postMessage(msg, transfer);
  }

  /** Starts a game (its console's `biosId`, if it has any), or without
   * one, a console to its BIOS's menu. With the user's memory `cards`; with
   * `room`, as that netplay room's game (a guest then gets the host's
   * cards). */
  async start(
    platform: Console,
    biosId: string,
    game: GameDetail | null,
    cards: Slots,
    room: RoomSnapshot | null = null,
    codes: CodeSet | null = null,
  ) {
    await this.launch(
      {
        console: platform,
        biosId,
        gameId: game?.id ?? null,
        cards,
        cue: game?.cue ?? null,
        files: game?.files ?? [],
        sbi: game?.sbi ?? false,
        room,
        codes,
      },
      platform === "ps2" && !!game && isSingStar(game),
      game?.title ?? null,
    );
  }

  /** A cartridge: a library's game (`id`, `files`), or one from the
   * player's computer (`cartridge.rom`; its `id` then only says where its
   * saves are on the server, if they are). */
  async startCartridge(
    platform: CartridgeConsole,
    game: { id: string | null; title: string; files: StartMessage["files"] },
    cartridge: CartridgeStart,
    room: RoomSnapshot | null = null,
  ) {
    this.single = true;
    const { id, files } = game;
    await this.launch(
      { console: platform, biosId: "", gameId: id, cards: [null, null], cue: null, files, sbi: false, room, codes: null, cartridge },
      false,
      game.title,
    );
  }

  /** The first Game Boy in greys, or greens. */
  setLook(look: Shades) {
    this.send({ type: "look", look });
  }

  /** Links one more console; takes that one away. */
  link(console: OtherConsole) {
    this.send({ type: "link", console });
  }

  unlink(id: number) {
    this.send({ type: "unlink", id });
  }

  /** What the cartridge's camera sees (128 by 112, black to white). */
  setSeen(view: Uint8Array) {
    this.send({ type: "seen", view }, [view.buffer]);
  }

  /** The sun on the cartridge's sensor, 0 to 255. */
  setLight(light: number) {
    this.send({ type: "light", light });
  }

  private unplugGun: (() => void) | null = null;

  /** In a controller's place on a Super Nintendo: its mouse, a light gun;
   * null: controllers only. */
  pointWith(pointer: Pointer | null) {
    this.send({ type: "point-with", pointer });
    this.plugGun(pointer === "scope" || pointer === "justifier", pointer === "scope");
    const mouse = this.mouse;
    if (pointer === "mouse") {
      const ratio = () => devicePixelRatio;
      mouse.plain = (dx, dy, down) => this.send({ type: "mouse", right: dx * ratio(), down: dy * ratio(), buttons: [down.has(0), down.has(2)] });
    } else if (mouse.plain) {
      mouse.release();
      mouse.plain = null;
    }
    this.showMouse();
  }

  /** A light gun, which the pointer aims on the screen: a click shoots (the
   * right button, away from the screen; or it is the gun's `second`). */
  plugGun(on: boolean, second = false) {
    this.unplugGun?.();
    this.unplugGun = null;
    if (!on) return this.send({ type: "gun", aim: null });
    const { screen } = this;
    const aim = (e: PointerEvent) => {
      const box = screen.getBoundingClientRect();
      const [x, y] = [(e.clientX - box.left) / box.width, (e.clientY - box.top) / box.height];
      const right = (e.buttons & 2) !== 0;
      const left = (e.buttons & 1) !== 0;
      this.send({ type: "gun", aim: { x: right && !second ? -1 : x, y, trigger: left || (right && !second), second: right && second } });
    };
    const menu = (e: Event) => e.preventDefault();
    const events = ["pointermove", "pointerdown", "pointerup", "pointerleave"] as const;
    for (const e of events) screen.addEventListener(e, aim);
    screen.addEventListener("contextmenu", menu);
    screen.classList.add("aimed");
    this.unplugGun = () => {
      for (const e of events) screen.removeEventListener(e, aim);
      screen.removeEventListener("contextmenu", menu);
      screen.classList.remove("aimed");
    };
    this.send({ type: "gun", aim: { x: -1, y: -1, trigger: false, second: false } });
  }

  showCards(name: string, file: Uint8Array) {
    this.send({ type: "cards", name, file });
  }

  /** What is plugged in a controller of the Nintendo 64's. */
  setPak(port: number, pak: Pak) {
    this.send({ type: "pak", port, pak });
  }

  setWireless(on: boolean) {
    this.send({ type: "wireless", on });
  }

  plugPrinter(on: boolean) {
    this.send({ type: "printer", on });
  }

  /** The cheat and patch codes enabled from now on. */
  setCodes(set: CodeSet | null) {
    this.send({ type: "codes", set: set ?? { codes: [], overclock: 100, ramMiB: 2, wide: false, noGteWidescreen: false } });
  }

  /** A disc from the player's computer (`disc`), with the BIOS `biosId`
   * (a server's) or the player's own (`local.bios`); with `room`, as that
   * room's game. Its memory cards and states: the browser's (`local`), or
   * a user's on the server (`saves`: the disc's save id, see api.lastUsed,
   * and the cards' ids). */
  async startLocal(
    platform: DiscConsole,
    biosId: string,
    disc: DiscFiles,
    local: Omit<LocalStart, "files" | "archive" | "sbi">,
    title: string,
    room: RoomSnapshot | null = null,
    codes: CodeSet | null = null,
    saves: { gameId: string; cards: Slots } | null = null,
  ) {
    const sbi = disc.sbi ?? null;
    await this.launch(
      {
        console: platform,
        biosId,
        gameId: saves?.gameId ?? null,
        cards: saves?.cards ?? [null, null],
        cue: disc.cue,
        files: disc.names.map((name, i) => ({ name, size: disc.sizes[i]! })),
        sbi: sbi !== null,
        room,
        codes,
        local: {
          ...local,
          files: disc.files,
          sbi,
          archive: disc.archive ? { kind: disc.archive.kind, disc: disc.archive.disc, indexes: disc.archive.indexes } : null,
        },
      },
      platform === "ps2" && isSingStar({ title }),
      title,
    );
  }

  private async launch(
    what: Pick<StartMessage, "console" | "biosId" | "gameId" | "cards" | "cue" | "files" | "sbi" | "room" | "codes"> & {
      local?: LocalStart;
      cartridge?: CartridgeStart;
    },
    singing = false,
    title: string | null = null,
  ) {
    recordGame({ title, console: what.console, bios: what.biosId, disc: what.local || what.cartridge?.rom ? "from the computer" : what.gameId ? "from the server" : "none" });
    // For the administrators' activity log: never in the game's way.
    if (what.gameId && !what.local && !what.cartridge?.rom) void api.played(what.gameId).catch(() => undefined);
    const { pad } = TRAITS[what.console];
    this.mouse.idle = pad !== "playstation";
    this.input.keyboardOf(pad);
    const canvas = newCanvas();
    const offscreen = canvas.transferControlToOffscreen();
    // Keep the canvas at its on-screen size in device pixels.
    this.resize = new ResizeObserver((entries) => {
      const entry = entries[0];
      if (!entry) return;
      const device = entry.devicePixelContentBoxSize?.[0];
      const box = entry.contentBoxSize[0];
      // Capped: a canvas too large is not drawn at all.
      const width = Math.min(MAX_CANVAS, Math.round(device?.inlineSize ?? (box?.inlineSize ?? 640) * devicePixelRatio));
      const height = Math.min(MAX_CANVAS, Math.round(device?.blockSize ?? (box?.blockSize ?? 480) * devicePixelRatio));
      this.send({ type: "viewport", width, height });
    });
    this.show(canvas);
    // The screen stays on while the game runs.
    keepScreenOn(!this.paused);
    let ring: SharedArrayBuffer | null = null;
    let microphones: SharedArrayBuffer | null = null;
    if (crossOriginIsolated) {
      try {
        ring = createRing();
        this.audio = new AudioContext({ sampleRate: TRAITS[what.console].soundRate, latencyHint: "interactive" });
        await this.audio.audioWorklet.addModule(workletUrl);
        const node = new AudioWorkletNode(this.audio, "ring-player", {
          outputChannelCount: [2],
          processorOptions: ring,
        });
        node.connect(this.audio.destination);
        if (singing) {
          microphones = createRing();
          this.listen(this.audio, microphones);
        }
        // Browsers start audio only once the page was clicked (or a key
        // pressed): do not wait for it, as a page opened from a link may
        // never be. Until then, the worker paces frames with a timer.
        const audio = this.audio;
        const report = () => this.send({ type: "audio", running: audio.state === "running" });
        audio.onstatechange = report;
        report();
        void audio.resume().catch(() => undefined);
        if (audio.state !== "running") {
          const unlock = () => {
            if (this.paused || audio.state === "closed") return;
            void audio.resume().then(() => {
              if (audio.state === "running") {
                window.removeEventListener("pointerdown", unlock, true);
                window.removeEventListener("keydown", unlock, true);
              }
            });
          };
          window.addEventListener("pointerdown", unlock, true);
          window.addEventListener("keydown", unlock, true);
        }
      } catch (e) {
        console.warn("audio disabled", e);
        ring = null;
      }
    } else {
      console.warn("not cross-origin isolated: audio disabled");
    }
    this.send(
      {
        type: "start",
        ...what,
        local: what.local ?? null,
        cartridge: what.cartridge ?? null,
        canvas: offscreen,
        audio: ring,
        singstar: singing,
        microphones,
        microphoneRate: this.audio?.sampleRate ?? 48_000,
        smooth: this.smooth,
        scale: this.scale,
        webgpu: webgpuAllowed(),
      },
      [offscreen],
    );
    this.pollInput();
  }

  /** The canvas the game is seen on, from now on. */
  private show(canvas: HTMLCanvasElement) {
    this.screen.replaceChildren(canvas, this.mouseOver, this.pausedOver, this.waitingOver, this.padNote);
    this.showMouse();
    this.resize?.disconnect();
    this.resize?.observe(canvas);
  }

  /** Draws on the GPU (WebGPU) or in software from now on, for this session:
   * the setting (`webgpuAllowed`) stays. The game runs on. Resolves once
   * done, with why when it could not (it is then drawn as before). */
  setWebgpu(on: boolean): Promise<string | null> {
    if (this.switching) return Promise.resolve("a change is under way");
    // A canvas has one kind of context for good: a new one, shown once it
    // has a picture.
    const canvas = newCanvas();
    const offscreen = canvas.transferControlToOffscreen();
    return new Promise((done) => {
      this.switching = { canvas, done };
      this.send({ type: "webgpu", on, canvas: offscreen }, [offscreen]);
    });
  }

  /** The browser had no space for the disc; it has since agreed to keep the
   * site's data, and may allow more. */
  private discFull = false;
  private moreSpace = false;

  private retryDisc() {
    if (!this.discFull || !this.moreSpace) return;
    this.moreSpace = false;
    this.send({ type: "keep-disc", on: true });
  }

  /** Downloads the server's disc whole to this computer while playing, and
   * plays from there; or removes it. Kept for the next plays. */
  keepDisc(on: boolean) {
    this.moreSpace = false;
    this.discFull = false;
    this.send({ type: "keep-disc", on });
    if (!on) return;
    // Else the browser may clear it, short of space. Firefox asks the
    // player, and allows much more then (half the drive, not 10 GB): what
    // did not fit while it asked is tried again.
    void navigator.storage
      ?.persist?.()
      .then((granted) => {
        this.moreSpace = granted;
        this.retryDisc();
      })
      .catch(() => undefined);
  }

  private onMessage(msg: FromWorker) {
    switch (msg.type) {
      case "codes-refused":
        this.cb.onCodesRefused?.(msg.refused);
        break;
      case "started":
        this.pal = msg.pal;
        this.renderer = msg.renderer;
        this.send({ type: "precise", on: this.precise });
        this.send({ type: "widescreen", on: this.widescreen });
        this.cb.onDrawing(msg.webgpu, msg.precise);
        this.cb.onStatus("Running");
        record("game-running", { webgpu: msg.webgpu, renderer: msg.renderer, pal: msg.pal, scale: this.scale, sound: this.audio?.state ?? "none" });
        break;
      case "renderer": {
        const s = this.switching;
        this.switching = null;
        this.renderer = msg.renderer;
        if (s && !msg.error) this.show(s.canvas);
        // What draws now may show it, or not.
        this.send({ type: "precise", on: this.precise });
        this.cb.onDrawing(msg.webgpu, msg.precise);
        record("renderer", { webgpu: msg.webgpu, renderer: msg.renderer, error: msg.error ?? null });
        s?.done(msg.error ?? null);
        break;
      }
      case "stats":
        // A PS2 game sets PAL timing itself, after the BIOS.
        this.pal = msg.pal;
        if (!this.paused) {
          recordStats(msg);
          const gpu = this.renderer ? ` · ${this.renderer}` : "";
          // Emulation's time per frame against what a frame allows: past
          // it, the game slows down.
          const budget = 1000 / (this.pal ? 50 : 60);
          const load = ` · ${msg.frameMs.toFixed(1)} ms/frame, slowest ${msg.frameMsMax.toFixed(1)} (of ${budget.toFixed(budget % 1 ? 1 : 0)})`;
          this.cb.onStatus(`${msg.fps.toFixed(0)} fps · ${msg.width}×${msg.height}${this.autoNote}${this.pal ? " · PAL" : ""}${load}${gpu}`);
        }
        break;
      case "auto-scale":
        record("resolution", { scale: msg.scale, chosen: msg.chosen });
        this.autoNote = msg.scale < msg.chosen ? ` (${msg.scale}× while catching up)` : "";
        break;
      case "pad":
        this.analog[msg.port] = msg.analog;
        this.rumble[msg.port] = [msg.small, msg.large];
        this.shake(msg.port);
        if (msg.port === this.shownPort) this.showAnalog();
        break;
      case "state-saved":
        this.cb.onStatus(`Saved to slot ${msg.slot}`);
        this.cb.onStateSaved?.(msg.slot);
        break;
      case "local-state":
        void (this.cb.onLocalState?.(msg.slot, msg.state, msg.shot) ?? Promise.resolve()).then(
          () => this.onMessage({ type: "state-saved", slot: msg.slot }),
          (e: unknown) => this.cb.onStatus(`Error: keeping the state: ${String(e)}`),
        );
        break;
      case "card-written":
        this.cb.onCardWritten?.(msg.slot, msg.data);
        break;
      case "state-loaded":
        this.cb.onStatus(`Loaded slot ${msg.slot}`);
        break;
      case "disc-kept":
        this.discFull = msg.full ?? false;
        this.cb.onDiscKept?.(msg);
        this.retryDisc();
        break;
      case "disc-wait":
        void this.discWait(msg.waiting);
        break;
      case "swapped":
        this.cb.onStatus("Disc changed");
        break;
      case "saved":
        this.cb.onStatus(`Memory card ${msg.slot + 1} saved`);
        break;
      case "cartridge-written":
        this.cb.onCartridgeWritten?.(msg.data, msg.of);
        break;
      case "senses":
        if (msg.senses.includes("pads")) {
          this.single = false;
          this.input.seats.shared = true;
          this.input.seats.setPlayers(PORTS);
        }
        this.cb.onSenses?.(msg.senses);
        break;
      case "size":
        this.screen.style.setProperty("--ratio", `${msg.width} / ${msg.height}`);
        break;
      case "cards-taken":
        this.cb.onCards?.(msg.name, msg.error);
        break;
      case "linked":
        this.single = !msg.ids.length;
        this.input.seats.setPlayers(msg.ids.length + 1);
        this.cb.onLinked?.(msg.ids, msg.error ?? null, msg.wireless, msg.cards);
        break;
      case "print":
        this.cb.onPrint?.(msg.lines);
        break;
      case "cartridge-saved":
        this.cb.onStatus("Cartridge saved");
        break;
      case "log":
        recordLog(msg.level, "worker", msg.text);
        break;
      case "net":
        recordNet(msg.status);
        this.input.together = msg.status.state !== "ended";
        this.holds = msg.status.ports.map((p) => p.includes(msg.status.me));
        this.mine = Math.max(0, this.holds.indexOf(true));
        this.showAnalog();
        this.cb.onNet?.(msg.status);
        break;
      case "net-out":
        this.cb.onNetOut?.(msg.data, msg.datagram === true);
        break;
      case "error":
        recordLog("error", "game", msg.message);
        void checkUpdated();
        this.cb.onStatus(`Error: ${msg.message.replace(/^Error: /, "")}`);
        break;
    }
  }

  /** A gamepad button pressed while paused resumes the game (not one held
   * since before, nor with another window in front). */
  private pollResume() {
    if (!this.paused && !this.padsUntilReleased) return;
    const held = this.input.held();
    if (this.padsUntilReleased) this.padsUntilReleased = held.some((m) => m !== 0);
    if (!this.paused) return;
    const before = this.padsHeld;
    this.padsHeld = held;
    if (!before || this.inputSuspended || !document.hasFocus()) return;
    if (held.some((m, i) => (m & ~(before[i] ?? 0)) !== 0)) {
      this.padsUntilReleased = true;
      this.togglePause();
    }
  }

  private pollInput = () => {
    this.pollResume();
    // In a room, what plays here is polled as port 1: the one held there.
    const modes = this.input.together ? [this.analog[this.mine]!] : this.analog;
    const polled = this.input.poll(modes, !this.padsUntilReleased);
    const { buttons, axes, home } = this.inputSuspended
      ? {
          buttons: polled.buttons.map(() => 0),
          axes: polled.axes.map((): typeof polled.axes[number] => [128, 128, 128, 128]),
          home: polled.home.map(() => false),
        }
      : polled;
    const key = buttons.join(",");
    if (key !== this.lastButtons) {
      this.lastButtons = key;
      this.send({ type: "buttons", ports: buttons });
    }
    const axesKey = axes.join(";");
    if (axesKey !== this.lastAxes) {
      this.lastAxes = axesKey;
      this.send({ type: "axes", ports: axes });
    }
    // The gamepad's Home button is the Analog button.
    home.forEach((pressed, port) => {
      if (pressed && !this.homeHeld[port]) this.pressAnalog(port);
      this.homeHeld[port] = pressed;
    });
    const now = performance.now();
    if (now - this.rumbleAt > 800) {
      this.rumbleAt = now;
      this.rumble.forEach(([small, large], port) => {
        if (small || large) this.shake(port);
      });
    }
    this.raf = requestAnimationFrame(this.pollInput);
  };

  /** Rumbles as a port's controller is asked to: in a room, only here if
   * it is held here. */
  private shake(port: number) {
    const [small, large] = this.rumble[port]!;
    if (!this.input.together) this.input.rumble(port, small, large);
    else if (this.holds[port]) this.input.rumble(0, small, large);
  }

  private showPadNote(pad: string, seat: Seat, here: boolean) {
    const player = seat === null ? "" : `player ${seat + 1}`;
    this.padNote.textContent = this.input.together || this.single
      ? `${pad} ${here ? "connected" : "disconnected"}`
      : here
        ? `${pad} connected: ${player || "it does not play yet, as every player has a gamepad. Click Players to give it to one"}`
        : `${pad} disconnected${player ? `: it was ${player}'s` : ""}`;
    this.padNote.classList.add("shown");
    clearTimeout(this.padNoteTimer);
    this.padNoteTimer = window.setTimeout(() => this.padNote.classList.remove("shown"), 5000);
  }

  /** The port whose mode the toolbar shows: the keyboard's, or in a room
   * the one held. */
  private get shownPort(): number {
    return this.input.together ? this.mine : this.input.keyboard;
  }

  /** Whether each port's controller has its sticks on. */
  get analogModes(): readonly boolean[] {
    return this.analog;
  }

  /** The devices' players changed. */
  seatsChanged() {
    this.showAnalog();
  }

  /** Tells whether the controller here has its sticks, when that changes. */
  private showAnalog() {
    const analog = this.analog[this.shownPort]!;
    if (analog === this.analogShown) return;
    this.analogShown = analog;
    this.cb.onAnalog(analog);
    this.showMouse();
  }

  /** Says how to capture the mouse, while it is on and the game has sticks. */
  private showMouse() {
    this.mouseOver.hidden = !this.mouse.wanted || this.mouse.captured || !(this.analogShown || this.mouse.plain) || this.paused;
  }

  /** The mouse as the right stick: on (call it on a click) or off. */
  setMouse(on: boolean) {
    this.mouse.on = on;
    this.showMouse();
  }

  /** A controller's Analog button (the keyboard's, unless said). */
  pressAnalog(port: number = this.input.keyboard) {
    this.send({ type: "analog-button", port });
  }

  /** The server does not give the disc (or does again): says why. */
  private async discWait(waiting: boolean) {
    if (!waiting) {
      record("disc-back", { seconds: Math.round((performance.now() - this.waitingSince) / 1000) });
      this.waitingSince = 0;
      this.waitingOver.hidden = true;
      this.cb.onStatus(this.paused ? "Paused" : "Running");
      return;
    }
    const since = (this.waitingSince = performance.now());
    const refused = await refusedHere();
    // It went on meanwhile.
    if (this.waitingSince !== since) return;
    record("disc-wait", { why: refused ? "refused" : "no answer" });
    const title = refused ? "The server refuses this browser" : "The server does not answer";
    this.waitingOver.replaceChildren(
      h("strong", {}, title),
      h(
        "span",
        {},
        refused
          ? "The game is kept as it is, and goes on once the server lets you in again. Open the site in another tab: it may ask you to sign in, or to show that you are human."
          : "The game is kept as it is, and goes on once the server answers. Check this computer's connection.",
      ),
    );
    if (refused) this.waitingOver.append(h("a.button", { href: "/", target: "_blank", rel: "noopener" }, "Open the site"));
    this.waitingOver.hidden = false;
    this.cb.onStatus(`Error: ${title.toLowerCase()}: the game waits for its disc`);
  }

  private onVisibility = () => {
    // Do not run in the background; the user resumes explicitly.
    if (document.hidden && !this.paused) this.togglePause();
  };

  /** Fast-forward: on or off; returns the new state. */
  toggleFast(): boolean {
    this.fast = !this.fast;
    this.send({ type: "fast", on: this.fast });
    return this.fast;
  }

  /** Precise geometry on or off; returns the new state. */
  togglePrecise(): boolean {
    this.precise = !this.precise;
    saveFlag(PRECISE_KEY, this.precise);
    this.send({ type: "precise", on: this.precise });
    return this.precise;
  }

  /** Widescreen on or off (`on`: to set it); returns the new state. */
  setWidescreen(on = !this.widescreen): boolean {
    this.widescreen = on;
    saveFlag(WIDESCREEN_KEY, on);
    this.send({ type: "widescreen", on });
    return on;
  }

  togglePause() {
    this.paused = !this.paused;
    this.send({ type: "pause", paused: this.paused });
    if (this.paused) void this.audio?.suspend();
    else void this.audio?.resume();
    keepScreenOn(!this.paused);
    this.padsHeld = null;
    this.pausedOver.hidden = !this.paused;
    if (this.paused) this.mouse.release();
    this.showMouse();
    record("pause", { paused: this.paused });
    this.cb.onPause(this.paused);
    this.cb.onStatus(this.paused ? "Paused" : "Running");
  }

  /** The running game becomes the room's: the host's, as it is. */
  attachNetplay(room: RoomSnapshot) {
    this.send({ type: "net-attach", room });
  }

  /** A message from the room. */
  netIn(data: string | ArrayBuffer) {
    this.send({ type: "net-in", data }, typeof data === "string" ? [] : [data]);
  }

  /** Host: who drives each controller. */
  setNetPorts(ports: Ports) {
    this.send({ type: "net-ports", ports });
  }

  /** Split screen (see SplitView). */
  setNetView(view: SplitView) {
    this.send({ type: "net-view", view });
  }

  leaveNetplay() {
    this.send({ type: "net-leave" });
  }

  reset() {
    this.send({ type: "reset" });
  }

  /** Goes back in the game while `on` (see `Machine`'s). */
  rewind(on: boolean) {
    this.send({ type: "rewind", on });
  }

  saveState(slot: number) {
    this.cb.onStatus(`Saving to slot ${slot}…`);
    this.send({ type: "save-state", slot });
  }

  /** `data`: a local disc's state, from the browser's store. */
  loadState(slot: number, data?: Uint8Array) {
    this.cb.onStatus(`Loading slot ${slot}…`);
    this.send({ type: "load-state", slot, data });
  }

  /** Changes discs (multi-disc games). */
  swapDisc(game: GameDetail) {
    this.cb.onStatus("Changing disc…");
    this.send({ type: "swap", gameId: game.id, cue: game.cue, files: game.files, sbi: game.sbi });
  }

  /** Cycles the internal resolution: 1×, 2×, 3×, 4×. */
  cycleScale(): number {
    this.scale = (this.scale % 4) + 1;
    try {
      localStorage.setItem(SCALE_KEY, String(this.scale));
    } catch {
      // Private mode: not remembered.
    }
    this.send({ type: "scale", scale: this.scale });
    return this.scale;
  }

  toggleSmooth(): boolean {
    this.smooth = !this.smooth;
    try {
      localStorage.setItem(SMOOTH_KEY, this.smooth ? "1" : "0");
    } catch {
      // Private mode: not remembered.
    }
    this.send({ type: "smooth", smooth: this.smooth });
    return this.smooth;
  }

  /** A SingStar disc: the chosen microphones recorded into `ring` once
   * the user allows it (the adapter is plugged in, silent, until then). */
  private listen(audio: AudioContext, ring: SharedArrayBuffer) {
    this.recorder = new AudioWorkletNode(audio, "ring-recorder", { numberOfInputs: 2, numberOfOutputs: 0, processorOptions: ring });
    void this.setMicrophones(chosenMicrophones(), false);
  }

  /** The microphones recorded from now on (device ids, "" the browser's
   * default; null none): the first player's, the second's. Kept for next
   * time unless `remember` is false. Resolves once both are open (or
   * refused). */
  async setMicrophones(ids: MicrophoneChoice, remember = true): Promise<void> {
    if (remember) saveMicrophones(ids);
    const audio = this.audio;
    const recorder = this.recorder;
    if (!audio || !recorder || !navigator.mediaDevices) return;
    this.micSources.forEach((s) => s.disconnect());
    this.micSources = [];
    this.microphones.forEach((m) => m?.getTracks().forEach((t) => t.stop()));
    this.microphones = [null, null];
    // Two channels where the device has them (SingStar's own adapter: left
    // the first player's microphone, right the second's); browsers may mix
    // to one otherwise. No processing: it bends the pitch.
    const open = (id: string) =>
      navigator.mediaDevices.getUserMedia({
        audio: {
          ...(id ? { deviceId: { exact: id } } : {}),
          channelCount: { ideal: 2 },
          echoCancellation: false,
          noiseSuppression: false,
          autoGainControl: false,
        },
      });
    const streams = await Promise.all(
      ids.map((id) =>
        id === null
          ? Promise.resolve(null)
          : open(id).catch((e: unknown) => {
              console.warn("no microphone", id, e);
              return null;
            }),
      ),
    );
    if (audio.state === "closed" || this.recorder !== recorder) {
      streams.forEach((s) => s?.getTracks().forEach((t) => t.stop()));
      return;
    }
    this.microphones = streams;
    streams.forEach((stream, input) => {
      if (!stream) return;
      const source = audio.createMediaStreamSource(stream);
      source.connect(recorder, 0, input);
      this.micSources.push(source);
    });
  }

  /** The microphones recording, by player (their labels). */
  get microphonesOpen(): (string | null)[] {
    return this.microphones.map((m) => m?.getAudioTracks()[0]?.label ?? null);
  }

  stop() {
    // The worker stops, saves the memory cards the game wrote, and says
    // so: it ends then (or after a while, should the server not answer).
    recordGameEnd();
    this.send({ type: "stop" });
    cancelAnimationFrame(this.raf);
    this.rumble.forEach((_, port) => this.input.rumble(port, 0, 0));
    this.resize?.disconnect();
    clearTimeout(this.padNoteTimer);
    this.input.dispose();
    this.mouse.dispose();
    keepScreenOn(false);
    document.removeEventListener("visibilitychange", this.onVisibility);
    void this.audio?.close();
    this.microphones.forEach((m) => m?.getTracks().forEach((t) => t.stop()));
    const end = () => this.worker.terminate();
    const timeout = setTimeout(end, STOP_TIMEOUT_MS);
    this.worker.onmessage = (e: MessageEvent<FromWorker>) => {
      if (e.data.type !== "stopped") return;
      clearTimeout(timeout);
      end();
    };
  }
}

/** Whether requests are refused here, rather than not answered: a proxy
 * before the server that sends them elsewhere, or a login that ended. */
async function refusedHere(): Promise<boolean> {
  try {
    const r = await fetch("/api/me", { cache: "no-store", redirect: "manual" });
    return r.type === "opaqueredirect" || r.status === 401 || r.status === 403 || r.status === 429;
  } catch {
    return false;
  }
}

function newCanvas(): HTMLCanvasElement {
  const canvas = document.createElement("canvas");
  canvas.width = 640;
  canvas.height = 480;
  return canvas;
}

/** A SingStar disc (its USB adapter and microphones). */
export function isSingStar(game: { title: string; name?: string | null }): boolean {
  return /singstar/i.test(`${game.title} ${game.name ?? ""}`);
}

/** The microphones for SingStar's two players: device ids ("" the
 * browser's default), null for none. */
export type MicrophoneChoice = [string | null, string | null];

const MICROPHONES_KEY = "texel.microphones";

/** The microphones last chosen: the default one for the first player,
 * none for the second, at first. */
export function chosenMicrophones(): MicrophoneChoice {
  try {
    const v: unknown = JSON.parse(localStorage.getItem(MICROPHONES_KEY) ?? "null");
    if (Array.isArray(v) && v.length === 2 && v.every((x) => x === null || typeof x === "string")) return v as MicrophoneChoice;
  } catch {
    // Not remembered, or unreadable: the default.
  }
  return ["", null];
}

function saveMicrophones(ids: MicrophoneChoice) {
  try {
    localStorage.setItem(MICROPHONES_KEY, JSON.stringify(ids));
  } catch {
    // Private mode: not remembered.
  }
}

/** The microphones there are (labelled once one was allowed). */
export async function microphoneDevices(): Promise<MediaDeviceInfo[]> {
  const all = (await navigator.mediaDevices?.enumerateDevices().catch(() => [])) ?? [];
  return all.filter((d) => d.kind === "audioinput" && d.deviceId !== "default" && d.deviceId !== "communications");
}
