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
  takeSave?(now: boolean, which: number): Uint8Array | undefined;
  /** Draws in another worker (see rdp-client.ts), or here again. */
  drawElsewhere?(send?: (words: Uint32Array<ArrayBuffer>, pictures: number) => void, answer?: () => Uint32Array | undefined): void;
  readonly drawingLost?: boolean;
  /** Goes back a little, and shows it. False: no further. */
  rewind?(): boolean;
  /** How long to show that (ms). */
  readonly rewindPause?: number;
  /** The first Game Boy's shades. */
  setLook?(look: string): void;
  readonly senses?: string;
  setView?(view: Uint8Array): void;
  /** The sun on the cartridge's sensor, 0 to 255. */
  setLight?(light: number): void;
  /** A light gun's aim on the picture (255 down: away from it); -1 across:
   * none is plugged in. `second`: its other button. */
  setGun?(x: number, y: number, trigger: boolean, second: boolean): void;
  /** What is plugged in a controller's place (`Pointer`; "": nothing). */
  pointWith?(pointer: string): void;
  /** Its mouse moved so far since last told, in the picture's dots. */
  moveMouse?(right: number, down: number, leftButton: boolean, rightButton: boolean): void;
  /** What is plugged in a controller (a `Pak`). */
  setPak?(port: number, pak: string): void;
  /** The next one linked is this controller's. */
  placeNext?(port: number): void;
  plugPrinter?(on: boolean): void;
  takePrint?(): Uint8Array | undefined;
  /** Other consoles, each by an id of its own: its cartridge at hand (or
   * no more), linked with what it saved, gone; the ids of those linked, from
   * the second console on; which one is seen and heard (4: all). */
  prepare?(id: number, rom: Uint8Array, look: string): void;
  forget?(id: number): void;
  plug?(id: number, save: Uint8Array): void;
  unplug?(id: number): void;
  linked?(): Uint32Array;
  /** Cards with dot codes, where one of the consoles reads them: a file of
   * them, or a picture (a PGM). */
  takesCards?(): boolean;
  showCards?(file: Uint8Array): void;
  /** They have wireless adapters in place of the cable. */
  setWireless?(on: boolean): void;
  isWireless?(): boolean;
  show?(which: number): void;
  /** The first console alone: the host's, in a room. */
  resetFirst?(): void;
  /** In a room: nothing of this computer's own counts. */
  setTogether?(on: boolean): void;
  /** Cheat and patch codes; those refused, and why. */
  setCodes?(codes: string): string;
  setOverclock?(percent: number): void;
  setRamSize?(mib: number): void;
}

/** What a room asks of one besides (netplay.ts). */
export interface RoomMachine extends Machine {
  /** Of the whole machine, for members to compare. */
  stateChecksum(): number;
  /** The states kept to go back to, by slot (rollback). */
  rewindSave(slot: number): void;
  rewindLoad(slot: number): void;
  rewindChecksum(slot: number): number | undefined;
  /** Frames run again are drawn scaled only when they are shown. */
  redrawScaled?(): void;
  holdScaled?(on: boolean): void;
  memoryCard?(slot: number): Uint8Array | undefined;
  /** SingStar's microphones (the PS2). */
  microphoneSamples?(rate: number, samples: Int16Array): void;
}
