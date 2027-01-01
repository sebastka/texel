// Games' pictures, in lists of thousands: asked for near the screen, a few at
// a time, and not while the page scrolls fast: scrolling past hundreds asks
// for none of them. A server that says "too many requests" (a proxy in front of Texel
// may count them) is left alone for a while, then asked again.

/** How far from the screen they are loaded, in pixels. */
const NEAR = 400;
/** Faster than this, in pixels a second, nothing is asked for... */
const FAST = 2_000;
/** ...until the page has not scrolled that fast for this long, in ms. */
const SETTLES = 150;
/** Asked for at once. */
const AT_ONCE = 6;
/** Times one is asked for again, when something went wrong on the way. */
const AGAIN = 4;
/** The first wait after "too many requests", and the longest, in ms. */
const WAIT = 5_000;
const MAX_WAIT = 60_000;

interface Wanted {
  src: string;
  /** There is no such picture. */
  none: () => void;
  tries: number;
}

const wanted = new WeakMap<HTMLImageElement, Wanted>();
/** Near the screen, in the order they came there. */
const near = new Set<HTMLImageElement>();
let loading = 0;
/** The page's last scroll, and its last fast one. */
let scrolled = { at: 0, y: 0 };
let fast = -Infinity;
let timer: number | undefined;
/** Nothing is asked for before. */
let quietUntil = 0;
let wait = WAIT;

addEventListener(
  "scroll",
  () => {
    const now = { at: performance.now(), y: scrollY };
    // (After a pause: a jump is fast, a wheel's first step is not.)
    const ms = Math.min(Math.max(now.at - scrolled.at, 1), 100);
    if ((Math.abs(now.y - scrolled.y) / ms) * 1000 > FAST) fast = now.at;
    scrolled = now;
  },
  { passive: true },
);

const watch = new IntersectionObserver(
  (entries) => {
    for (const e of entries) {
      const img = e.target as HTMLImageElement;
      if (e.isIntersecting && wanted.has(img)) near.add(img);
      else near.delete(img);
    }
    next();
  },
  { rootMargin: `${NEAR}px 0px` },
);

/** Asks for what may be, and comes back for the rest. */
function next() {
  clearTimeout(timer);
  const now = performance.now();
  const later = Math.max(quietUntil, fast + SETTLES) - now;
  if (later > 0) {
    if (near.size) timer = window.setTimeout(next, later + 5);
    return;
  }
  for (const img of near) {
    if (loading >= AT_ONCE) return; // The next to arrive calls.
    near.delete(img);
    const w = wanted.get(img);
    // (Taken off the page: it is watched still, should it come back.)
    if (w && img.isConnected) void load(img, w);
  }
}

async function load(img: HTMLImageElement, w: Wanted) {
  loading++;
  let again = false;
  try {
    const r = await fetch(w.src);
    if (r.status === 200) {
      const url = URL.createObjectURL(await r.blob());
      const done = (shown: boolean) => () => {
        URL.revokeObjectURL(url);
        if (!shown) w.none();
      };
      img.addEventListener("load", done(true), { once: true });
      img.addEventListener("error", done(false), { once: true });
      img.src = url;
      wait = WAIT;
    } else if ([429, 502, 503, 504].includes(r.status)) {
      again = true;
      // (Several are refused together: one wait.)
      if (performance.now() >= quietUntil) {
        const asked = Number(r.headers.get("retry-after")) * 1000;
        quietUntil = performance.now() + Math.min(Math.max(asked || 0, wait), MAX_WAIT);
        wait = Math.min(wait * 2, MAX_WAIT);
      }
    } else w.none();
  } catch {
    again = true; // The network.
    quietUntil = Math.max(quietUntil, performance.now() + WAIT);
  }
  loading--;
  if (again && ++w.tries <= AGAIN) {
    // (Seen anew: near or not by now.)
    watch.unobserve(img);
    watch.observe(img);
  } else {
    watch.unobserve(img);
    wanted.delete(img);
    if (again) w.none();
  }
  next();
}

/** Shows `src` in an image once it is near the screen; `none`: there is no
 * such picture, or it cannot be had. */
export function loadPicture(img: HTMLImageElement, src: string, none: () => void) {
  wanted.set(img, { src, none, tries: 0 });
  watch.observe(img);
}
