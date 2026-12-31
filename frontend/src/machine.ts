// What the worker asks of an emulator, whichever the console: each module's
// class has it. What only some consoles have (sticks, discs, memory cards,
// enhancements) is optional.

export interface Machine {
  runFrame(): void;
  readonly frameWidth: number;
  readonly frameHeight: number;
  /** The last frame, RGBA. */
  frame(): Uint8ClampedArray;
  /** The sound since the last call: 16 bits, left and right. */
  takeAudio(): Int16Array;
  /** Runs at PAL's rate (see `Traits`). */
  readonly isPal: boolean;
  setButtons(port: number, pressed: number): void;
  reset(): void;
  /** (The PS2's is a promise: its GS's memory is read back from the GPU.) */
  saveState(): Uint8Array | Promise<Uint8Array>;
  loadState(state: Uint8Array): void;

  setAxes?(port: number, lx: number, ly: number, rx: number, ry: number): void;
  isAnalog?(port: number): boolean;
  pressAnalogButton?(port: number): boolean;
  /** The small motor's strength in the high byte, the large one's below. */
  rumble?(port: number): number;

  /** Its BIOS, named. */
  biosInfo?(): string;
  insertDisc?(
    cue: string | undefined,
    names: string[],
    sizes: Float64Array,
    read: (file: number, offset: number, length: number) => Uint8Array,
    sbi?: Uint8Array,
  ): void;
  openLid?(): void;
  /** (None: a blank card.) */
  insertMemoryCard?(slot: number, card?: Uint8Array): void;
  /** A card's image, if the game wrote it since the last call. */
  takeWrittenMemoryCard?(slot: number): Uint8Array | undefined;

  setResolutionScale?(scale: number): void;
  setPreciseGeometry?(on: boolean): void;
  setWidescreen?(on: boolean): void;
  /** A cartridge's memory, if the game wrote to it and it is time to keep
   * it (`now`: at once). To be asked every few seconds. */
  takeSave?(now: boolean): Uint8Array | undefined;
  /** Goes back a little, and shows it. False: no further. */
  rewind?(): boolean;
  /** The first Game Boy in greys rather than greens. */
  setGreys?(on: boolean): void;
  /** Cheat and patch codes; those refused, and why. */
  setCodes?(codes: string): string;
  setOverclock?(percent: number): void;
  setRamSize?(mib: number): void;
}
