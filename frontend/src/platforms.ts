// The consoles the library lists, by brand, and the header's brand button.

import type { Cartridges, CartridgeConsole, Console, DiscConsole, Platform } from "./api";
import { h } from "./dom";
import { dropdown } from "./menu";

export type Brand = "sony" | "nintendo" | "sega";

export const PLATFORMS: { id: Platform; name: string; brand: Brand }[] = [
  { id: "ps1", name: "PlayStation", brand: "sony" },
  { id: "ps2", name: "PlayStation 2", brand: "sony" },
  { id: "psp", name: "PSP", brand: "sony" },
  { id: "nes", name: "NES", brand: "nintendo" },
  { id: "gb", name: "Game Boy", brand: "nintendo" },
  { id: "snes", name: "Super Nintendo", brand: "nintendo" },
  { id: "n64", name: "Nintendo 64", brand: "nintendo" },
  { id: "gbc", name: "Game Boy Color", brand: "nintendo" },
  { id: "gba", name: "Game Boy Advance", brand: "nintendo" },
  { id: "gamecube", name: "GameCube", brand: "nintendo" },
  { id: "sg1000", name: "SG-1000", brand: "sega" },
  { id: "mastersystem", name: "Master System", brand: "sega" },
  { id: "megadrive", name: "Mega Drive", brand: "sega" },
  { id: "saturn", name: "Saturn", brand: "sega" },
  { id: "dreamcast", name: "Dreamcast", brand: "sega" },
];

/** The brands, each with an icon of its own drawing (24 by 24, stroked):
 * Sony, its controllers' four shapes; Nintendo, a directional pad; Sega, a
 * ringed planet. */
const BRANDS: { id: Brand; name: string; icon: string }[] = [
  {
    id: "sony",
    name: "Sony",
    icon: "M12 2.2l3.4 5.8H8.6zM18.8 9.2a2.8 2.8 0 1 0 0 5.6a2.8 2.8 0 1 0 0-5.6zM9.6 16.8l4.8 4.8M14.4 16.8l-4.8 4.8M2.6 9.4h5.2v5.2H2.6z",
  },
  { id: "nintendo", name: "Nintendo", icon: "M9 3h6v6h6v6h-6v6H9v-6H3V9h6zM12 11.9v.2" },
  {
    id: "sega",
    name: "Sega",
    icon: "M12 6a6 6 0 1 0 0 12a6 6 0 1 0 0-12zM17.6 9.6c3 .2 5 .9 5.2 2c.3 1.7-4.3 3.9-10.2 4.8C6.700 17.3 1.5 16.7 1.2 15c-.2-1.200 1.800-2.700 5-3.800",
  },
];

/** Whether its games are discs Texel plays, with memory cards and a BIOS. */
export const isDiscConsole = (p: Platform): p is DiscConsole => p === "ps1" || p === "ps2";

/** Whether Texel plays its cartridges. */
export const isCartridgeConsole = (p: Platform): p is CartridgeConsole => p === "gb" || p === "gbc" || p === "gba" || p === "nes" || p === "snes";

/** Whether Texel plays its games. */
export const isPlayed = (p: Platform): p is Console => isDiscConsole(p) || isCartridgeConsole(p);

/** Whether its games are cartridges: listed by title, checked against No-Intro. */
export const isCartridges = (p: Platform): p is Cartridges => ["nes", "gb", "snes", "n64", "gbc", "gba", "sg1000", "mastersystem", "megadrive"].includes(p);

export const isPlatform = (s: string | undefined): s is Platform => PLATFORMS.some((p) => p.id === s);

export const platformName = (p: Platform): string => PLATFORMS.find((x) => x.id === p)!.name;

export const brandOf = (p: Platform): Brand => PLATFORMS.find((x) => x.id === p)!.brand;

function icon(path: string): SVGSVGElement {
  const ns = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(ns, "svg");
  for (const [k, v] of Object.entries({
    viewBox: "0 0 24 24",
    width: "20",
    height: "20",
    "aria-hidden": "true",
    fill: "none",
    stroke: "currentColor",
    "stroke-width": "1.8",
    "stroke-linejoin": "round",
    "stroke-linecap": "round",
  }))
    svg.setAttribute(k, v);
  const shape = document.createElementNS(ns, "path");
  shape.setAttribute("d", path);
  svg.append(shape);
  return svg;
}

/** The header's button naming the brand shown, and its menu of brands: those
 * with a console among `listed`. */
export function brandMenu(current: Brand, listed: (p: Platform) => boolean, choose: (b: Brand) => void): HTMLElement {
  const consoles = PLATFORMS.filter((p) => listed(p.id));
  const brands = BRANDS.filter((b) => consoles.some((p) => p.brand === b.id));
  const shown = BRANDS.find((b) => b.id === current)!;
  const button = h(
    "button.ghost.brand-button",
    { title: "Choose a brand of consoles", "aria-label": `Brand: ${shown.name}` },
    icon(shown.icon),
    h("span.brand-label", {}, shown.name),
    h("span.brand-caret", { "aria-hidden": "true" }, "▾"),
  );
  let close: (focusButton: boolean) => void = () => undefined;
  const entries = brands.map((b) =>
    h(
      "button.menu-entry",
      {
        type: "button",
        role: "menuitemradio",
        "aria-checked": String(b.id === current),
        tabIndex: -1,
        onclick: () => {
          close(false);
          choose(b.id);
        },
      },
      icon(b.icon),
      h("span", {}, b.name),
      h("span.menu-detail", {}, consoles.filter((p) => p.brand === b.id).map((p) => p.name).join(", ")),
    ),
  );
  const menu = h("div.account-menu.brand-menu", { "aria-label": "Brand" }, ...entries);
  const made = dropdown("brand-choice", button, menu, entries[brands.indexOf(shown)]);
  close = made.close;
  return made.root;
}
