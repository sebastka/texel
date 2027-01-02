// What playing on each console Texel emulates needs: the player and its
// worker ask here, rather than for a console by name.

import type { Console } from "./api";
import { Button } from "./buttons";

export interface Traits {
  /** Its sound's rate, in Hz. */
  soundRate: number;
  /** Frames per second, by its picture's timing: NTSC's (or its only one),
   * and PAL's. */
  rate: number;
  palRate: number;
  /** Its controller's sticks: none, there once its Analog button is on, or
   * read by nearly every game. */
  sticks: "none" | "button" | "always";
  /** In rooms, goes back when an input was guessed wrong (rollback): needs
   * its state each frame. */
  rollback: boolean;
  /** Drawn with WebGPU where the browser has it. */
  webgpu: boolean;
  /** A pixel's width, its height being 1, for a small picture, which is
   * enlarged by a whole number while it is sharp; 0: the picture fills the
   * screen, 4:3. */
  pixel: number;
  /** What the screen is before the first picture comes. */
  ratio: number;
  /** Its controller, as drawn. */
  pad: "playstation" | "gb" | "gba" | "nes" | "snes" | "n64";
  /** Two players, each with a controller of theirs, and not one console in
   * the hands of both. */
  twoPads: boolean;
  /** Buttons its controller does not have, which go back in the game while
   * held (0: it does not go back). */
  rewind: number;
}

const PLAYSTATION = { webgpu: true, rollback: true, pixel: 0, ratio: 4 / 3, pad: "playstation", twoPads: true, rewind: 0 } as const;
const GAME_BOY: Traits = {
  soundRate: 44_100,
  rate: 59.73,
  palRate: 59.73,
  sticks: "none",
  webgpu: false,
  rollback: true,
  pixel: 1,
  ratio: 10 / 9,
  pad: "gb",
  twoPads: false,
  rewind: Button.L1 | Button.L2,
};

export const TRAITS: Record<Console, Traits> = {
  ps1: { soundRate: 44_100, rate: 59.83, palRate: 49.76, sticks: "button", ...PLAYSTATION },
  ps2: { soundRate: 48_000, rate: 59.83, palRate: 49.76, sticks: "always", ...PLAYSTATION, rollback: false },
  gb: GAME_BOY,
  gbc: GAME_BOY,
  // (Its L and R are the controller's.)
  gba: { ...GAME_BOY, ratio: 3 / 2, pad: "gba", rewind: Button.L2 },
  nes: { ...GAME_BOY, rate: 60.1, palRate: 50.01, pixel: 8 / 7, ratio: (256 * 8) / 7 / 224, pad: "nes", twoPads: true },
  // (Pictures of twice the dots and lines have the same shape.)
  snes: { ...GAME_BOY, rate: 60.1, palRate: 50.01, pixel: 8 / 7, ratio: (256 * 8) / 7 / 224, pad: "snes", twoPads: true, rewind: Button.L2 },
  // (Its picture fills a television's, however many dots it has. Its
  // controller has no Select.)
  n64: {
    soundRate: 44_100,
    rate: 59.83,
    palRate: 49.92,
    sticks: "always",
    webgpu: true,
    rollback: false,
    pixel: 0,
    ratio: 4 / 3,
    pad: "n64",
    twoPads: true,
    rewind: Button.Select,
  },
};
