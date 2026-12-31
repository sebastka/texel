// What a game saved in its cartridge, on its page: downloaded as a file
// other emulators read (.sav), replaced by such a file, or deleted.

import { api, type GameDetail } from "./api";
import { confirmButton } from "./cards";
import { h } from "./dom";
import { formatDateTime } from "./meta";

/** Throws, saying why, when `save` cannot be the game's: it would not start
 * with it. */
async function checked(game: GameDetail, save: ArrayBuffer) {
  const file = game.files[0];
  if (!file) throw new Error("the cartridge's file was not found");
  const [module, rom] = await Promise.all([
    import("./wasm/texel_web_gb.js").then(async (m) => (await m.default(), m)),
    // (Zipped ones are served by parts.)
    fetch(`/api/games/${encodeURIComponent(game.id)}/files/0`, { headers: { range: `bytes=0-${file.size - 1}` } }).then(async (r) => {
      if (!r.ok) throw new Error(`reading the cartridge: HTTP ${r.status}`);
      return new Uint8Array(await r.arrayBuffer());
    }),
  ]);
  module.checkSave(rom, new Uint8Array(save));
}

export function cartridgeSave(game: GameDetail): HTMLElement {
  let savedAt = game.savedAt;
  const status = h("p.error.small", { hidden: true, role: "alert" });
  const act = async (what: () => Promise<number | null>) => {
    status.hidden = true;
    try {
      savedAt = await what();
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
        await checked(game, data);
        await api.uploadCartridgeSave(game.id, data);
        return Date.now() / 1000;
      });
    },
  }) as HTMLInputElement;
  const line = h("p.muted.small");
  const buttons = h("div.card-actions");
  const choose = (label: string, title: string) => h("button.ghost.small-button", { onclick: () => input.click(), title }, label);
  const show = () => {
    line.textContent = savedAt
      ? `The game last saved in its cartridge on ${formatDateTime(new Date(savedAt * 1000))}.`
      : "What the game saves in its cartridge is kept in your account.";
    buttons.replaceChildren(
      ...(savedAt
        ? [
            h(
              "a.button.ghost.small-button",
              {
                href: api.cartridgeSaveUrl(game.id),
                download: `${(game.files[0]?.name ?? game.title).replace(/^.*[/#]/, "").replace(/\.\w+$/, "")}.sav`,
                title: "A file other emulators read",
              },
              "Download the save",
            ),
            choose("Replace…", "Replace this save with a file, from another emulator for example"),
            confirmButton("Delete", () => void act(() => api.deleteCartridgeSave(game.id).then(() => null))),
          ]
        : [choose("Upload a save…", "A file from another emulator, for example (.sav)")]),
    );
  };
  show();
  return h("div.cartridge-save", {}, line, buttons, status, input);
}
