// Which of the console's two players each input device here plays as: the
// keyboard (with the mouse), and each gamepad.

import { padName } from "./gamepad";

/** The first player's controller, the second's, or none. */
export type Seat = 0 | 1 | null;

/** What is asked of a gamepad here. */
type Pad = Pick<Gamepad, "id" | "index">;

/**
 * The devices' players, for one game: the keyboard is the first player's;
 * gamepads take the players who have none, in the order they come. They
 * keep them: one that drops out does not move the others, and finds its
 * player again when it is back.
 */
export class Seats {
  /** The keyboard's and the mouse's. */
  keyboard: 0 | 1 = 0;
  /** By `Gamepad.index`. */
  private readonly pads = new Map<number, { id: string; seat: Seat }>();
  /** Those of gamepads that dropped out, the latest last. */
  private readonly left: { id: string; seat: Seat }[] = [];
  /** Those there when the game starts are not news. */
  private started = false;
  /** A gamepad came, or dropped out. */
  onChange: (pad: string, seat: Seat, here: boolean) => void = () => undefined;

  /** The gamepads connected now. */
  update(now: readonly Pad[]) {
    for (const [index, { id, seat }] of this.pads) {
      if (now.some((p) => p.index === index && p.id === id)) continue;
      this.pads.delete(index);
      this.left.push({ id, seat });
      this.onChange(padName({ id }), seat, false);
    }
    for (const { index, id } of now) {
      if (this.pads.has(index)) continue;
      const seat = this.seatFor(id);
      this.pads.set(index, { id, seat });
      if (this.started) this.onChange(padName({ id }), seat, true);
    }
    this.started = true;
  }

  private seatFor(id: string): Seat {
    const free = ([0, 1] as const).filter((s) => ![...this.pads.values()].some((p) => p.seat === s));
    const back = this.left.findLastIndex((l) => l.id === id);
    const had = back >= 0 ? this.left.splice(back, 1)[0]!.seat : null;
    return had !== null && free.includes(had) ? had : (free[0] ?? null);
  }

  of(index: number): Seat {
    return this.pads.get(index)?.seat ?? null;
  }

  /** Gives a gamepad to a player (two may play as one). */
  give(index: number, seat: Seat) {
    const pad = this.pads.get(index);
    if (pad) pad.seat = seat;
  }

  /** Each player gets the other's devices. */
  swap() {
    const other = (s: 0 | 1) => (s === 0 ? 1 : 0);
    this.keyboard = other(this.keyboard);
    for (const p of [...this.pads.values(), ...this.left]) if (p.seat !== null) p.seat = other(p.seat);
  }
}
