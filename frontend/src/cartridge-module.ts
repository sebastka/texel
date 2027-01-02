// The emulators of the consoles played from cartridges: one module for most,
// and one of the Nintendo 64's own, loaded when they are needed.

import type { CartridgeConsole } from "./api";

/** What only some consoles need is in the first alone. */
type First = typeof import("./wasm/texel_web_cartridge.js");
type Module = Omit<First, "isForColor" | "programNeeded"> & Partial<Pick<First, "isForColor" | "programNeeded">>;

export async function cartridgeModule(console: CartridgeConsole) {
  const module = console === "n64" ? await import("./wasm/texel_web_n64.js") : await import("./wasm/texel_web_cartridge.js");
  await module.default();
  return module as Module;
}
