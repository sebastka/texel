// What a game saved in its cartridge, on its page and the Saves page: downloaded as a file
// other emulators read (.sav), replaced by such a file, or deleted.

import { api, type CartridgeSave, type GameDetail } from "./api";
import { confirmButton } from "./cards";
import { h } from "./dom";
import { romBytes } from "./local-rom";
import * as store from "./local-store";
import type { LocalRom } from "./local-store";
import { formatDateTime } from "./meta";

/** Where a cartridge's save is kept. */
interface Keeper {
  console: string;
  /** Unix seconds; null: none. */
  savedAt: number | null;
  /** Its file's name, without an extension. */
  name: string;
  rom: () => Promise<Uint8Array>;
  get: () => Promise<Uint8Array>;
  put: (save: ArrayBuffer) => Promise<unknown>;
  remove: () => Promise<unknown>;
  /** Where that is, for people. */
  where: string;
}

const stem = (file: string) => file.replace(/^.*[/#]/, "").replace(/\.\w+$/, "");

/** In the user's account: a library's game, or one from their computer. */
const inAccount = (console: string, id: string, savedAt: number | null, name: string, rom: () => Promise<Uint8Array>, user?: number): Keeper => ({
  console,
  savedAt,
  name,
  rom,
  get: async () => {
    const r = await fetch(api.cartridgeSaveUrl(id, user), { cache: "no-store" });
    if (!r.ok) throw new Error(`reading the save: HTTP ${r.status}`);
    return new Uint8Array(await r.arrayBuffer());
  },
  put: (save) => api.uploadCartridgeSave(id, save, user),
  remove: () => api.deleteCartridgeSave(id, user),
  where: "in your account",
});

/** A library's game's ROM. */
async function libraryRom(game: GameDetail): Promise<Uint8Array> {
  const file = game.files[0];
  if (!file) throw new Error("the cartridge's file was not found");
  // (Zipped ones are served by parts.)
  const r = await fetch(`/api/games/${encodeURIComponent(game.id)}/files/0`, { headers: { range: `bytes=0-${file.size - 1}` } });
  if (!r.ok) throw new Error(`reading the cartridge: HTTP ${r.status}`);
  return new Uint8Array(await r.arrayBuffer());
}

/** A library's game's. */
export const gameSave = (game: GameDetail): HTMLElement =>
  cartridgeSave(inAccount(game.console, game.id, game.savedAt, stem(game.files[0]?.name ?? game.title), () => libraryRom(game)));

/** The same on the Saves page, for a save of an account: `user`, another's
 * (administrators); `changed`, once it is another or gone. */
export const listedSave = (save: CartridgeSave, user: number | undefined, changed: () => void): HTMLElement =>
  cartridgeSave(
    inAccount(
      save.console ?? "",
      save.key,
      save.savedAt,
      [save.title ?? save.key, ...save.tags.map((t) => `(${t})`)].join(" "),
      async () => (save.game ? libraryRom(await api.game(save.game)) : romBytes(save.key)),
      user,
    ),
    { size: save.size, changed },
  );

/** A game's from the player's computer: in their account (`account`), or in
 * this browser. */
export const localRomSave = (rom: LocalRom, account: { savedAt: number | null } | null, listed?: Listed): HTMLElement =>
  cartridgeSave(
    account
      ? inAccount(rom.console, rom.hash, account.savedAt, stem(rom.file), () => romBytes(rom.hash))
      : {
          console: rom.console,
          savedAt: rom.savedAt && rom.savedAt / 1000,
          name: stem(rom.file),
          rom: () => romBytes(rom.hash),
          get: async () => {
            const save = (await store.get("roms", rom.hash))?.save;
            if (!save) throw new Error("this browser holds no save of this game any more");
            return save;
          },
          put: (save) => store.update("roms", rom.hash, (r) => ((r.save = new Uint8Array(save)), (r.savedAt = Date.now()))),
          remove: () => store.update("roms", rom.hash, (r) => ((r.save = null), (r.savedAt = null))),
          where: "in this browser",
        },
    listed,
  );

function download(bytes: Uint8Array, name: string) {
  const url = URL.createObjectURL(new Blob([bytes as Uint8Array<ArrayBuffer>]));
  h("a", { href: url, download: name }).click();
  setTimeout(() => URL.revokeObjectURL(url), 10_000);
}

/** On the Saves page: its size, and who hears of its changes. */
interface Listed {
  size: number;
  changed: () => void;
}

function cartridgeSave(kept: Keeper, listed?: Listed): HTMLElement {
  let { savedAt } = kept;
  const status = h("p.error.small", { hidden: true, role: "alert" });
  const act = async (what: () => Promise<number | null>) => {
    status.hidden = true;
    try {
      const was = savedAt;
      savedAt = await what();
      if (listed && savedAt !== was) listed.changed();
      show();
    } catch (e) {
      status.textContent = e instanceof Error ? e.message : String(e);
      status.hidden = false;
      show();
    }
  };
  const input = h("input", {
    type: "file",
    accept: ".sav,.srm,.ram,*",
    hidden: true,
    onchange: () => {
      const file = input.files?.[0];
      // (The same file again is a change too.)
      input.value = "";
      if (!file) return;
      void act(async () => {
        const data = await file.arrayBuffer();
        // (The game would not start with one that cannot be its own.)
        const [module, rom] = await Promise.all([import("./wasm/texel_web_cartridge.js").then(async (m) => (await m.default(), m)), kept.rom()]);
        module.checkSave(kept.console, rom, new Uint8Array(data));
        await kept.put(data);
        return Date.now() / 1000;
      });
    },
  }) as HTMLInputElement;
  const line = h("p.muted.small");
  const buttons = h("div.card-actions");
  const choose = (label: string, title: string) => h("button.ghost.small-button", { onclick: () => input.click(), title }, label);
  const show = () => {
    line.textContent = listed && savedAt
      ? `${Math.max(1, Math.round(listed.size / 1024))} KB · saved ${formatDateTime(new Date(savedAt * 1000))}`
      : savedAt
      ? `The game last saved in its cartridge on ${formatDateTime(new Date(savedAt * 1000))}.`
      : `What the game saves in its cartridge is kept ${kept.where}.`;
    buttons.replaceChildren(
      ...(savedAt
        ? [
            h(
              "button.ghost.small-button",
              {
                onclick: () => void act(async () => (download(await kept.get(), `${kept.name}.sav`), savedAt)),
                title: "A file other emulators read",
              },
              "Download the save",
            ),
            choose("Replace…", "Replace this save with a file, from another emulator for example"),
            confirmButton("Delete", () => void act(() => kept.remove().then(() => null))),
          ]
        : [choose("Upload a save…", "A file from another emulator, for example (.sav)")]),
    );
  };
  show();
  return h("div.cartridge-save", {}, line, buttons, status, input);
}
