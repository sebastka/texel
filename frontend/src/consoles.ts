// What playing on each console Texel emulates needs: the player and its
// worker ask here, rather than for a console by name.

import type { Console } from "./api";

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
  /** Drawn with WebGPU where the browser has it. */
  webgpu: boolean;
  /** A handheld: a player, and a small picture of square pixels, 10:9,
   * enlarged by a whole number while it is sharp. */
  handheld: boolean;
}

const HANDHELD: Traits = { soundRate: 44_100, rate: 59.73, palRate: 59.73, sticks: "none", webgpu: false, handheld: true };

export const TRAITS: Record<Console, Traits> = {
  ps1: { soundRate: 44_100, rate: 59.83, palRate: 49.76, sticks: "button", webgpu: true, handheld: false },
  ps2: { soundRate: 48_000, rate: 59.83, palRate: 49.76, sticks: "always", webgpu: true, handheld: false },
  gb: HANDHELD,
  gbc: HANDHELD,
};
