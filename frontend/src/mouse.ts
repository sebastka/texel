// The mouse as the right stick. A stick says how fast to turn, a mouse how
// far: what the mouse moved is kept, and played back as the stick pushed
// for as long as it takes. (The desktop app does the same: mouse.rs, in
// crates/player.)

/** The mouse's way, in pixels, that a stick pushed fully plays in 1 ms. */
const FULL = 0.7;
/** The way left is played back over about this long (ms): longer is
 * smoother, and later. */
const SMOOTH_MS = 35;
/** No more than this is kept (ms, the stick pushed fully): the camera must
 * not turn on long after the hand stopped. */
const LATE_MS = 120;
/** Games take a stick pushed less than about this for one at rest. */
const REST = 0.25;
/** Less than this is nothing: the stick comes to rest. */
const LEAST = 0.03;

export class MouseStick {
  private x = 0;
  private y = 0;

  /** The mouse moved. */
  move(dx: number, dy: number) {
    this.x += dx;
    this.y += dy;
    const way = Math.hypot(this.x, this.y);
    const most = LATE_MS * FULL;
    if (way > most) {
      this.x *= most / way;
      this.y *= most / way;
    }
  }

  rest() {
    this.x = this.y = 0;
  }

  /** The stick (-1 to 1, right and down) for the next `ms`. */
  take(ms: number): [number, number] {
    const way = Math.hypot(this.x, this.y);
    const pushed = Math.min(1, way / (SMOOTH_MS * FULL));
    if (pushed < LEAST) return [0, 0];
    const left = Math.max(0, 1 - (pushed * ms * FULL) / way);
    const out = (REST + (1 - REST) * pushed) / way;
    const stick: [number, number] = [this.x * out, this.y * out];
    this.x *= left;
    this.y *= left;
    return stick;
  }
}

const ON_KEY = "texel.mouse";
const SPEED_KEY = "texel.mouseSpeed";
export const SPEEDS = { least: 0.2, most: 3, step: 0.1 };

function kept(key: string): string | null {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}

function keep(key: string, value: string) {
  try {
    localStorage.setItem(key, value);
  } catch {
    // Private mode: not remembered.
  }
}

/** Whether there is a mouse to play with (not on a phone). */
export function hasMouse(): boolean {
  return matchMedia("(any-pointer: fine)").matches && "requestPointerLock" in Element.prototype;
}

const NONE: ReadonlySet<number> = new Set();

/** The mouse, playing once it is on (kept in this browser) and captured: by
 * a click on the picture, until Escape. */
export class Mouse {
  private readonly stick = new MouseStick();
  /** `MouseEvent.button` of those held. */
  private readonly down = new Set<number>();
  private last = performance.now();
  private isOn = hasMouse() && kept(ON_KEY) === "1";
  private speedNow = Math.max(SPEEDS.least, Math.min(SPEEDS.most, Number(kept(SPEED_KEY)) || 1));
  /** The console's controllers have no stick for it to be. */
  idle = false;
  /** The console has a mouse of its own: told of each move, in pixels, and
   * of the buttons held (`MouseEvent.button`), instead. */
  plain: ((dx: number, dy: number, down: ReadonlySet<number>) => void) | null = null;
  /** Called when it is captured, or let go. */
  onCapture: () => void = () => undefined;

  constructor(private readonly screen: HTMLElement) {
    screen.addEventListener("click", this.onClick);
    document.addEventListener("pointerlockchange", this.onLock);
    document.addEventListener("mousemove", this.onMove);
    document.addEventListener("mousedown", this.onButton);
    document.addEventListener("mouseup", this.onButton);
    document.addEventListener("contextmenu", this.onMenu);
  }

  dispose() {
    this.release();
    this.screen.removeEventListener("click", this.onClick);
    document.removeEventListener("pointerlockchange", this.onLock);
    document.removeEventListener("mousemove", this.onMove);
    document.removeEventListener("mousedown", this.onButton);
    document.removeEventListener("mouseup", this.onButton);
    document.removeEventListener("contextmenu", this.onMenu);
  }

  get on(): boolean {
    return this.isOn;
  }

  /** A click on the picture captures it. */
  get wanted(): boolean {
    return this.plain !== null || (this.isOn && !this.idle);
  }

  /** On (captured at once: call it on a click) or off. */
  set on(on: boolean) {
    this.isOn = on;
    keep(ON_KEY, on ? "1" : "0");
    if (on) this.capture();
    else this.release();
  }

  get speed(): number {
    return this.speedNow;
  }

  set speed(speed: number) {
    this.speedNow = speed;
    keep(SPEED_KEY, String(speed));
  }

  get captured(): boolean {
    return document.pointerLockElement === this.screen;
  }

  release() {
    if (this.captured) document.exitPointerLock();
  }

  /** Buttons held (`MouseEvent.button`), and the stick since last asked. */
  take(): { down: ReadonlySet<number>; stick: [number, number] } {
    if (this.plain) return { down: NONE, stick: [0, 0] };
    const now = performance.now();
    // (After a pause, or a slow frame: not a long push.)
    const ms = Math.min(50, now - this.last);
    this.last = now;
    return { down: this.down, stick: this.stick.take(ms) };
  }

  private capture() {
    // Refused for a second after Escape, by some browsers: another click.
    void Promise.resolve(this.screen.requestPointerLock()).catch(() => undefined);
  }

  private readonly onClick = () => {
    if (this.wanted && !this.captured) this.capture();
  };
  private readonly onLock = () => {
    this.stick.rest();
    this.down.clear();
    this.plain?.(0, 0, this.down);
    this.onCapture();
  };
  private readonly onMove = (e: MouseEvent) => {
    if (this.captured && this.plain) this.plain(e.movementX, e.movementY, this.down);
    else if (this.captured) this.stick.move(e.movementX * this.speedNow, e.movementY * this.speedNow);
  };
  private readonly onButton = (e: MouseEvent) => {
    if (!this.captured) return;
    e.preventDefault();
    if (e.type === "mousedown") this.down.add(e.button);
    else this.down.delete(e.button);
    this.plain?.(0, 0, this.down);
  };
  private readonly onMenu = (e: Event) => {
    if (this.captured) e.preventDefault();
  };
}
