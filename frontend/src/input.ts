// Keyboard, mouse and gamepad input: controller button masks (1 = pressed)
// and analog sticks.

import { Button } from "./buttons";
import { mappingFor, pressed, stick, CONTROLS } from "./gamepad";
import type { Mouse } from "./mouse";
import { type Axes, PORTS } from "./protocol";
import { Seats } from "./seats";

export { Button };

/**
 * The left stick's keys: up, left, down, right. In digital mode, they are
 * the D-pad's.
 */
export const STICK_KEYS = ["KeyW", "KeyA", "KeyS", "KeyD"] as const;

/**
 * Keyboard layout, by `KeyboardEvent.code`. Split like the controller: the
 * left hand has the left stick (WASD) and L1/L2, the right hand the face
 * buttons in their diamond (I J K L) and R1/R2, or the D-pad (the arrows).
 */
export const KEYS: Record<string, number> = {
  ArrowUp: Button.Up,
  ArrowDown: Button.Down,
  ArrowLeft: Button.Left,
  ArrowRight: Button.Right,
  KeyI: Button.Triangle,
  KeyJ: Button.Square,
  KeyK: Button.Cross,
  KeyL: Button.Circle,
  KeyQ: Button.L1,
  KeyE: Button.R1,
  Digit1: Button.L2,
  Digit3: Button.R2,
  KeyC: Button.L3,
  KeyV: Button.R3,
  Enter: Button.Start,
  ShiftRight: Button.Select,
  Backspace: Button.Select,
};

/**
 * The Nintendo 64's: its stick on WASD, and the yellow C buttons where the
 * arrows are, as they look around in most games; Z under the left thumb. (Its
 * C buttons to the left and down are a gamepad's sticks pressed in, or its
 * right stick: see crates/n64/src/console.rs.)
 */
export const N64_KEYS: Record<string, number> = {
  ArrowUp: Button.Triangle,
  ArrowDown: Button.R3,
  ArrowLeft: Button.L3,
  ArrowRight: Button.Circle,
  KeyT: Button.Up,
  KeyG: Button.Down,
  KeyF: Button.Left,
  KeyH: Button.Right,
  KeyJ: Button.Square,
  KeyK: Button.Cross,
  Space: Button.L2,
  KeyQ: Button.L1,
  KeyE: Button.R1,
  Enter: Button.Start,
  Backspace: Button.Select,
};

/** The mouse's buttons, by `MouseEvent.button`, while the game has it. */
export const MOUSE_BUTTONS: Record<number, number> = { 0: Button.R1, 1: Button.R3, 2: Button.L1 };

/** Whether a key of `keys` plays. */
function plays(keys: Record<string, number>, code: string): boolean {
  return keys[code] !== undefined || (STICK_KEYS as readonly string[]).includes(code);
}

/** A stick's place (-1 to 1) as the controller gives it. */
const byte = (v: number) => Math.max(0, Math.min(255, Math.round((v + 1) * 127.5)));

/** The key goes to a field of the page, not to the game. */
function typing(e: KeyboardEvent): boolean {
  const t = e.target;
  return t instanceof HTMLInputElement || t instanceof HTMLSelectElement || t instanceof HTMLTextAreaElement;
}

/** A key that resumes a paused game: any that types something, or plays.
 * Not Escape (it leaves full screen), Tab, nor the function keys. */
function resumes(keys: Record<string, number>, e: KeyboardEvent): boolean {
  if (e.repeat || e.ctrlKey || e.metaKey || e.altKey || typing(e)) return false;
  return e.key.length === 1 || plays(keys, e.code);
}

/** Enter or Space on a button or a link: it is pressed. */
function presses(e: KeyboardEvent): boolean {
  return (e.code === "Enter" || e.code === "Space") && e.target instanceof Element && e.target.closest("button, a, summary") !== null;
}

export class Input {
  /** What each key is. */
  private layout: Record<string, number> = KEYS;
  /** The keys held, by `KeyboardEvent.code`. */
  private readonly keys = new Set<string>();
  /** Who plays with what. */
  readonly seats = new Seats();
  /** In a room: one player here, whichever they are there. The keyboard,
   * the mouse and the first gamepad are theirs, as port 1's. */
  together = false;
  /** The game is paused, and a key may resume it. */
  paused: () => boolean = () => false;
  /** Called on a key press that resumes it. */
  onResume: () => void = () => undefined;
  /** The key that resumed the game, until released. */
  private resumedBy: string | null = null;
  private readonly onKey = (e: KeyboardEvent) => {
    // Released wherever the focus is now: the key would stay held.
    if (e.type === "keyup") this.keys.delete(e.code);
    if (e.type === "keydown" && resumes(this.layout, e) && this.paused()) {
      // Only that: the game does not get it, nor its repeats. The page's
      // buttons (Resume, or the states') keep Enter and Space.
      this.resumedBy = e.code;
      if (presses(e)) return;
      e.preventDefault();
      this.onResume();
      return;
    }
    if (e.code === this.resumedBy) {
      if (e.type === "keyup") this.resumedBy = null;
      else if (e.repeat) return e.preventDefault();
      else this.resumedBy = null;
    }
    if (!plays(this.layout, e.code) || e.ctrlKey || e.metaKey || e.altKey || typing(e)) return;
    e.preventDefault();
    if (e.type === "keydown") this.keys.add(e.code);
  };
  private readonly onBlur = () => {
    this.keys.clear();
  };

  constructor(private readonly mouse: Mouse) {
    window.addEventListener("keydown", this.onKey);
    window.addEventListener("keyup", this.onKey);
    window.addEventListener("blur", this.onBlur);
  }

  /** The keyboard is the controller of a console, by its name as drawn. */
  keyboardOf(pad: string) {
    this.layout = pad === "n64" ? N64_KEYS : KEYS;
  }

  dispose() {
    window.removeEventListener("keydown", this.onKey);
    window.removeEventListener("keyup", this.onKey);
    window.removeEventListener("blur", this.onBlur);
  }

  /** Buttons held on the gamepads (a bit each, the Home button too; not the
   * sticks, which may rest off centre), one mask a pad, by its index. */
  held(): number[] {
    const held: number[] = [0, 0, 0, 0];
    for (const pad of this.gamepads()) {
      const { mapping } = mappingFor(pad);
      held[pad.index] = CONTROLS.reduce((m, c, i) => (pressed(pad, mapping.buttons[c.name]) ? m | (1 << i) : m), 0);
    }
    return held;
  }

  /** The gamepads connected. */
  gamepads(): Gamepad[] {
    // Missing on insecure origins (plain http, but for localhost).
    const pads = (navigator.getGamepads?.() ?? []).filter((p): p is Gamepad => p !== null && p.connected);
    this.seats.update(pads);
    return pads;
  }

  /** The keyboard's port, which the mouse plays on too. */
  get keyboard(): number {
    return this.together ? 0 : this.seats.keyboard;
  }

  /** The gamepads playing, with their ports. */
  private playing(): [Gamepad, number][] {
    const pads = this.gamepads();
    if (this.together) return pads.slice(0, 1).map((p) => [p, 0]);
    return pads.flatMap((p): [Gamepad, number][] => {
      const seat = this.seats.of(p.index);
      return seat === null ? [] : [[p, seat]];
    });
  }

  /**
   * Buttons and sticks of each port, from the devices of its player. In
   * digital mode, the left stick also drives the d-pad, as there is nothing
   * else to read it. `pads`: false leaves the gamepads out.
   */
  poll(analog: readonly boolean[], pads = true): { buttons: number[]; axes: Axes[]; home: boolean[] } {
    const buttons = Array.from({ length: PORTS }, () => 0);
    const sticks = Array.from({ length: PORTS }, (): Axes => [0, 0, 0, 0]);
    const own = this.keyboard;
    for (const code of this.keys) buttons[own]! |= this.layout[code] ?? 0;
    const { down, stick: right } = this.mouse.take();
    for (const b of down) buttons[own]! |= MOUSE_BUTTONS[b] ?? 0;
    const [up, left, back, forth] = STICK_KEYS.map((k) => Number(this.keys.has(k))) as [number, number, number, number];
    const [x, y] = [forth - left, back - up];
    // As far to the corners as to the sides: a stick moves in a circle.
    const far = Math.max(1, Math.hypot(x, y));
    sticks[own] = [x / far, y / far, ...right];
    const home = buttons.map(() => false);
    for (const [pad, i] of pads ? this.playing() : []) {
      // The pad's layout: set up by the user, else the browser's standard one.
      const { mapping } = mappingFor(pad);
      let mask = 0;
      for (const c of CONTROLS) {
        if (c.bit !== null && pressed(pad, mapping.buttons[c.name])) mask |= c.bit;
      }
      home[i]! ||= pressed(pad, mapping.buttons.analog);
      (["lx", "ly", "rx", "ry"] as const).forEach((n, k) => {
        // The keyboard's or the pad's, whichever is pushed further.
        const v = stick(pad, mapping.sticks[n]);
        if (Math.abs(v) > Math.abs(sticks[i]![k]!)) sticks[i]![k] = v;
      });
      buttons[i]! |= mask;
    }
    sticks.forEach(([lx, ly], i) => {
      if (analog[i]) return;
      if (lx < -0.5) buttons[i]! |= Button.Left;
      if (lx > 0.5) buttons[i]! |= Button.Right;
      if (ly < -0.5) buttons[i]! |= Button.Up;
      if (ly > 0.5) buttons[i]! |= Button.Down;
    });
    return { buttons, axes: sticks.map((s) => s.map(byte) as Axes), home };
  }

  /** Drives the motors (0-1 each) of a port's gamepads, when they have any. */
  rumble(port: number, small: number, large: number) {
    for (const [pad, seat] of this.playing()) if (seat === port) this.shake(pad, small, large);
  }

  private shake(pad: Gamepad, small: number, large: number) {
    const actuator = pad.vibrationActuator;
    if (!actuator) return;
    if (small === 0 && large === 0) void actuator.reset().catch(() => undefined);
    else
      void actuator
        .playEffect("dual-rumble", { duration: 1000, strongMagnitude: large, weakMagnitude: small })
        .catch(() => undefined);
  }
}
