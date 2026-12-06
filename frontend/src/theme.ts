// The app's look: a theme, and a mode.
//
// Themes (brand/<theme>/: its stylesheet, logo and favicon): Texel, the
// default, and Graphite. The theme is the account's (it follows the user
// from browser to browser), and kept in this browser too, to draw the
// first page in it before the account is known.
//
// The mode, light or dark: the system's, unless chosen with the header's
// toggle. It is this browser's (light or dark often depends on the device,
// or the hour). Choosing the system's mode goes back to following it.

import "@fontsource/share-tech-mono/400.css";
import "./brand/texel/theme.css";
import "./brand/graphite/theme.css";
import graphiteIcon from "./brand/graphite/icon.svg?url";
import { h } from "./dom";

export type Theme = "texel" | "graphite";

export const THEMES: { id: Theme; name: string; about: string }[] = [
  { id: "texel", name: "Texel", about: "Texel's own look: flat, in your system's font." },
  { id: "graphite", name: "Graphite", about: "Raised panels and keys, with a monospace font." },
];

const THEME_KEY = "texel.theme";
const MODE_KEY = "texel.mode";

export const isTheme = (t: unknown): t is Theme => THEMES.some((x) => x.id === t);

/** A user's theme: Texel when the server gives one this page does not know
 * (another version's). */
export const themeOf = (user: { theme: unknown }): Theme => (isTheme(user.theme) ? user.theme : "texel");

function load(key: string): string | null {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}

function store(key: string, value: string | null) {
  try {
    if (value === null) localStorage.removeItem(key);
    else localStorage.setItem(key, value);
  } catch {
    // Private mode: not remembered.
  }
}

/** The theme last shown in this browser. */
export function cachedTheme(): Theme {
  const t = load(THEME_KEY);
  return isTheme(t) ? t : "texel";
}

/** Texel's favicon, as index.html has it. */
let texelIcon: string | null = null;

/** Shows the page in a theme (and remembers it in this browser). */
export function applyTheme(theme: Theme) {
  const root = document.documentElement;
  if (theme === "texel") delete root.dataset.theme;
  else root.dataset.theme = theme;
  const icon = document.querySelector<HTMLLinkElement>('link[rel="icon"]');
  if (icon) {
    texelIcon ??= icon.href;
    icon.href = theme === "graphite" ? graphiteIcon : texelIcon;
  }
  store(THEME_KEY, theme === "texel" ? null : theme);
}

// --- Mode --------------------------------------------------------------------------

type Mode = "light" | "dark";

const systemLight = matchMedia("(prefers-color-scheme: light)");
const systemMode = (): Mode => (systemLight.matches ? "light" : "dark");

/** The mode chosen in this browser, if any. */
function chosenMode(): Mode | null {
  const m = load(MODE_KEY);
  return m === "light" || m === "dark" ? m : null;
}

/** The mode the page is in. */
const currentMode = (): Mode => chosenMode() ?? systemMode();

/** Shows the page in a mode: `null`, the system's. */
function applyMode(mode: Mode | null) {
  const root = document.documentElement;
  if (mode) root.dataset.mode = mode;
  else delete root.dataset.mode;
}

applyMode(chosenMode());

/** The toggles shown (one per header drawn), to update when the mode does. */
const toggles = new Set<WeakRef<HTMLButtonElement>>();

function refreshToggles() {
  for (const ref of toggles) {
    const button = ref.deref();
    if (button?.isConnected) drawToggle(button);
    else toggles.delete(ref);
  }
}

// The system's mode changes (sunset, say): the page follows it, unless one
// was chosen; the toggles show what they would switch to.
systemLight.addEventListener("change", refreshToggles);

/** A 20 px icon: a sun or a moon (the mode a click switches to). */
function icon(mode: Mode): SVGSVGElement {
  const ns = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(ns, "svg");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("width", "20");
  svg.setAttribute("height", "20");
  svg.setAttribute("aria-hidden", "true");
  svg.setAttribute("fill", "none");
  svg.setAttribute("stroke", "currentColor");
  svg.setAttribute("stroke-width", "2");
  svg.setAttribute("stroke-linecap", "round");
  const path = document.createElementNS(ns, "path");
  path.setAttribute(
    "d",
    mode === "light"
      ? "M12 7a5 5 0 1 0 0 10a5 5 0 1 0 0-10zM12 1v2M12 21v2M4.2 4.2l1.4 1.4M18.4 18.4l1.4 1.4M1 12h2M21 12h2M4.2 19.8l1.4-1.4M18.4 5.6l1.4-1.4"
      : "M21 12.8A9 9 0 1 1 11.2 3a7 7 0 0 0 9.8 9.8z",
  );
  svg.append(path);
  return svg;
}

function drawToggle(button: HTMLButtonElement) {
  const next: Mode = currentMode() === "dark" ? "light" : "dark";
  const label = next === "light" ? "Light mode" : "Dark mode";
  button.replaceChildren(icon(next));
  button.title = label;
  button.setAttribute("aria-label", label);
}

/** The header's light/dark toggle. */
export function modeToggle(): HTMLButtonElement {
  const button = h("button.ghost.mode-toggle", { type: "button" }) as HTMLButtonElement;
  button.onclick = () => {
    const next: Mode = currentMode() === "dark" ? "light" : "dark";
    // The system's mode: follow the system again.
    const chosen = next === systemMode() ? null : next;
    store(MODE_KEY, chosen);
    applyMode(chosen);
    refreshToggles();
  };
  drawToggle(button);
  toggles.add(new WeakRef(button));
  return button;
}
