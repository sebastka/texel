// The Saves page. The PlayStations' memory cards, per console: their own, named, inserted in
// whichever game they play (chosen before it starts). Here: creating,
// renaming and deleting cards, and their saves (with their icons): delete
// a save, copy or move it to another card, download or replace a card.
// The other consoles' games save in their cartridges: one save a game,
// listed here too. Administrators see and manage anyone's, the same way
// (`owner`).

import { ApiError, api, type Card, type CardSave, type CartridgeConsole, type CartridgeSave, type Console, type DiscConsole } from "./api";
import { listedSave, localRomSave } from "./cartridge-save";
import { h } from "./dom";
import { localCardsSection } from "./local-page";
import { animate } from "./save-icon";
import * as store from "./local-store";
import type { Shell } from "./main";
import { isCartridgeConsole } from "./platforms";

const CONSOLE_NAMES: Record<DiscConsole, string> = { ps1: "PlayStation", ps2: "PlayStation 2" };

export function size(bytes: number): string {
  return bytes >= 1024 * 1024 ? `${(bytes / 1024 / 1024).toFixed(1)} MB` : `${Math.round(bytes / 1024)} KB`;
}

/** A card's list of saves, their rows made by `row` with their icon: the
 * PS2's then move (`icons`: the card's, see save-icon.ts). */
export function savesList(saves: CardSave[], row: (save: CardSave, icon: HTMLElement) => HTMLElement, icons: () => Promise<Uint8Array>): HTMLElement {
  const stills = new Map<string, HTMLElement>();
  const list = h(
    "ul.saves",
    {},
    ...saves.map((s) => {
      const i = icon(s);
      if (s.picture) stills.set(s.id, i);
      return row(s, i);
    }),
  );
  animate(list, stills, icons);
  return list;
}

/** A save's icon: the PlayStation's, animated through its frames; the
 * PS2's, a 3D model, as the server or the files module drew it. */
function icon(save: CardSave): HTMLElement {
  if (save.picture) return h("img.save-icon.drawn", { src: `data:image/png;base64,${save.picture}`, alt: "" });
  const canvas = h("canvas.save-icon", { width: 16, height: 16 });
  const frames = (save.icon ?? []).map((b64) => {
    const bytes = Uint8ClampedArray.from(atob(b64), (c) => c.charCodeAt(0));
    return new ImageData(bytes, 16, 16);
  });
  const ctx = canvas.getContext("2d");
  if (!ctx || !frames.length) return h("span.save-icon.empty");
  let k = 0;
  ctx.putImageData(frames[0]!, 0, 0);
  if (frames.length > 1) {
    const timer = setInterval(() => {
      if (!canvas.isConnected) return clearInterval(timer);
      k = (k + 1) % frames.length;
      ctx.putImageData(frames[k]!, 0, 0);
    }, 250);
  }
  return canvas;
}

/** A button that acts on its second click: no dialog boxes. */
export function confirmButton(label: string, run: () => void): HTMLElement {
  const b = h(
    "button.ghost.small-button.danger",
    {
      onclick: () => {
        if (b.dataset.armed) run();
        else {
          b.dataset.armed = "1";
          b.textContent = `${label}: sure?`;
        }
      },
    },
    label,
  );
  return b;
}

/** A visitor's memory cards: those kept in this browser. */
async function renderBrowserCards(shell: Shell, platform: DiscConsole) {
  const status = h("p.error", { hidden: true, role: "alert" });
  const fail = (e: unknown) => {
    status.textContent = e instanceof Error ? e.message : String(e);
    status.hidden = false;
  };
  const kept = await store.all("cards").catch(() => [] as store.LocalCard[]);
  const roms = await savedRoms();
  shell.app.replaceChildren(
    shell.header("saves"),
    h(
      "main.page",
      {},
      h("div.page-head", {}, h("h1", {}, "Saves")),
      shell.consoleTabs("saves", platform, (c) => (isCartridgeConsole(c) ? roms : kept).filter((k) => k.console === c).length),
      h(
        "p.muted",
        {},
        "Your memory cards, kept in this browser: you choose which ones a disc gets on its page, and its games save to " +
          "them. Here, their saves (copy one to another card, move it, or delete it), and import or export a card's image.",
      ),
      status,
      localCardsSection(platform, fail).element,
    ),
  );
}

/** `owner`: another user's cards (administrators). */
async function renderCards(shell: Shell, platform: DiscConsole, owner?: number) {
  const me = shell.me();
  if (!me) return renderBrowserCards(shell, platform);
  const user = owner !== undefined && owner !== me?.id ? owner : undefined;
  const status = h("p.error", { hidden: true, role: "alert" });
  const fail = (e: unknown) => {
    status.textContent = e instanceof ApiError ? e.message : String(e);
    status.hidden = false;
  };
  const body = h("div.cards", {}, h("p.muted", {}, "Loading…"));
  const tabs = h("div");
  const name = h("input", { placeholder: "Name", maxLength: 64, required: true, "aria-label": "New card's name" });
  const reload = () => void renderCards(shell, platform, user);
  const act = async (what: () => Promise<unknown>) => {
    status.hidden = true;
    try {
      await what();
      reload();
    } catch (e) {
      fail(e);
    }
  };
  const create = h(
    "form.card-new",
    {
      onsubmit: (e: Event) => {
        e.preventDefault();
        const n = name.value.trim();
        if (n) void act(() => api.createCard(platform, n, user));
      },
    },
    name,
    h("button.primary", { type: "submit" }, "New card"),
  );
  const title = h("h1", {}, "Saves");
  // Cards left in this browser (from discs played before their saves went
  // to the server): copied to the account on request.
  const browser = h("div");
  if (user === undefined) {
    const kept = (await store.all("cards").catch(() => [] as store.LocalCard[])).filter((k) => k.console === platform);
    if (kept.length) {
      const copy = (k: store.LocalCard) =>
        k.bytes
          ? h(
              "button.ghost.small-button",
              {
                title: "A card of your account with the same saves (this one stays here until you delete it)",
                onclick: () =>
                  void act(async () => {
                    const card = await api.createCard(platform, k.name);
                    await api.uploadCard(card.id, k.bytes!.slice().buffer);
                  }),
              },
              "Copy to my account",
            )
          : null;
      browser.replaceChildren(
        h("h2", {}, "In this browser"),
        h("p.muted.small", {}, "Cards kept in this browser, from discs played before their saves went to your account."),
        localCardsSection(platform, fail, undefined, copy, false).element,
      );
    }
  }
  shell.app.replaceChildren(
    shell.header("saves"),
    h(
      "main.page",
      {},
      h("div.page-head", {}, title),
      tabs,
      h(
        "p.muted",
        {},
        user === undefined
          ? "Your memory cards, yours alone: you choose which ones a game gets before it starts, and it saves to them. " +
              "Here, their saves: copy one to another card, move it, or delete it."
          : "Another user's memory cards, as an administrator: what you change here is theirs (and in the activity log). " +
              "A game they are playing writes its card again as it saves.",
      ),
      create,
      status,
      body,
      browser,
    ),
  );
  let all: Card[];
  let cartridges: CartridgeSave[];
  try {
    [all, cartridges] = await Promise.all([api.cards(undefined, user), api.cartridgeSaves(user)]);
    if (user !== undefined) {
      const name = (await api.users()).find((u) => u.id === user)?.name ?? `user ${user}`;
      title.textContent = `Saves of ${name}`;
    }
  } catch (e) {
    body.replaceChildren();
    return fail(e);
  }
  const suffix = user === undefined ? "" : `/${user}`;
  tabs.replaceChildren(shell.consoleTabs("saves", platform, (c) => (isCartridgeConsole(c) ? cartridges : all).filter((x) => x.console === c).length, suffix));
  const cards = all.filter((c) => c.console === platform);
  name.value = `Card ${cards.length + 1}`;
  if (!cards.length) {
    body.replaceChildren(
      h(
        "p.muted",
        {},
        user === undefined
          ? `No ${CONSOLE_NAMES[platform]} memory card yet: create one here, or one is made for the first game you start.`
          : `No ${CONSOLE_NAMES[platform]} memory card.`,
      ),
    );
    return;
  }

  const copyForm = (card: Card, save: CardSave) => {
    const others = cards.filter((c) => c.id !== card.id);
    const target = h(
      "select",
      { "aria-label": "Destination card" },
      ...others.map((c) => h("option", { value: String(c.id) }, c.name)),
    );
    const go = (move: boolean) => () => void act(() => api.copySave(card.id, save.id, Number(target.value), move, user));
    return h(
      "div.copy-form",
      { hidden: true },
      ...(others.length
        ? [
            target,
            h("button.ghost.small-button", { onclick: go(false) }, "Copy"),
            h("button.ghost.small-button", { onclick: go(true) }, "Move"),
          ]
        : [h("span.muted.small", {}, "Create another card to copy it to.")]),
    );
  };

  const saveRow = (card: Card, save: CardSave, icon: HTMLElement) => {
    const form = copyForm(card, save);
    return h(
      "li.save",
      {},
      icon,
      h("div.save-name", {}, h("div", {}, save.title || save.id), h("div.muted.small.mono", {}, save.id)),
      h("span.muted.small.nowrap", {}, size(save.size)),
      h(
        "div.save-actions",
        {},
        h("button.ghost.small-button", { onclick: () => (form.hidden = !form.hidden) }, "Copy or move…"),
        confirmButton("Delete", () => void act(() => api.deleteSave(card.id, save.id, user))),
      ),
      form,
    );
  };

  const cardBox = (card: Card) => {
    const upload = h("input", {
      type: "file",
      hidden: true,
      onchange: () => {
        const file = upload.files?.[0];
        if (file) void act(async () => api.uploadCard(card.id, await file.arrayBuffer(), user));
      },
    }) as HTMLInputElement;
    // Renaming in place.
    const title = h("h2", {}, card.name);
    const rename = h("input", { value: card.name, maxLength: 64, required: true, "aria-label": "Card name" });
    const renameForm = h(
      "form.card-rename",
      {
        hidden: true,
        onsubmit: (e: Event) => {
          e.preventDefault();
          const n = rename.value.trim();
          if (n && n !== card.name) void act(() => api.renameCard(card.id, n, user));
          else renameForm.hidden = true;
        },
      },
      rename,
      h("button.ghost.small-button", { type: "submit" }, "Save"),
    );
    const saves = card.saves ?? [];
    const updated = new Date(card.updatedAt * 1000).toLocaleString();
    return h(
      "section.card-box",
      {},
      h(
        "div.card-head",
        {},
        h(
          "div",
          {},
          title,
          renameForm,
          h(
            "div.muted.small",
            {},
            card.error
              ? card.error
              : card.formatted === false
                ? "Not formatted: a game formats it"
                : `${saves.length} save${saves.length === 1 ? "" : "s"}, ${size(card.free ?? 0)} free of ${size(card.capacity ?? 0)}`,
            ` · written ${updated}`,
          ),
        ),
        h(
          "div.card-actions",
          {},
          h(
            "button.ghost.small-button",
            {
              onclick: () => {
                renameForm.hidden = !renameForm.hidden;
                if (!renameForm.hidden) rename.select();
              },
            },
            "Rename",
          ),
          h(
            "a.button.ghost.small-button",
            { href: api.cardUrl(card.id, user), download: `${card.name}.${card.console === "ps1" ? "mcd" : "ps2"}` },
            "Download",
          ),
          h("button.ghost.small-button", { onclick: () => upload.click(), title: "Replace this card with an image file" }, "Replace…"),
          confirmButton("Delete the card", () => void act(() => api.deleteCard(card.id, user))),
          upload,
        ),
      ),
      saves.length ? savesList(saves, (s, i) => saveRow(card, s, i), () => api.cardIcons(card.id, card.updatedAt, user)) : null,
    );
  };

  body.replaceChildren(...cards.map(cardBox));
}

/** This browser's cartridges with a save. */
const savedRoms = async () => (await store.all("roms").catch(() => [] as store.LocalRom[])).filter((r) => r.save);

/** A cartridge's save, in a list: its cover and title, a link to its page. */
function cartridgeBox(save: { key: string; console: Console | null; title: string; tags: string[]; page: string | null }, controls: HTMLElement, ...more: (Node | null)[]) {
  const cover = h("img.save-cover", { alt: "", loading: "lazy", hidden: true });
  if (save.console) {
    cover.onload = () => (cover.hidden = false);
    cover.src = api.catalogImage(save.console, save.key);
  }
  const title = save.page ? h("a", { href: save.page }, save.title) : save.title;
  return h(
    "section.card-box.cartridge-box",
    {},
    h("div.save-cover-box", {}, cover),
    h("div.save-name", {}, h("h2", {}, title), save.tags.length ? h("div.muted.small", {}, save.tags.join(" · ")) : null, controls, ...more),
  );
}

/** What the games of a console of cartridges saved. */
async function renderCartridges(shell: Shell, platform: CartridgeConsole, owner?: number) {
  const me = shell.me();
  const user = owner !== undefined && owner !== me?.id ? owner : undefined;
  const title = h("h1", {}, "Saves");
  const tabs = h("div");
  const status = h("p.error", { hidden: true, role: "alert" });
  const body = h("div.cards", {}, h("p.muted", {}, "Loading…"));
  const reload = () => void renderCartridges(shell, platform, owner);
  const fail = (e: unknown) => {
    status.textContent = e instanceof Error ? e.message : String(e);
    status.hidden = false;
  };
  shell.app.replaceChildren(
    shell.header("saves"),
    h(
      "main.page",
      {},
      h("div.page-head", {}, title),
      tabs,
      h(
        "p.muted",
        {},
        user !== undefined
          ? "What another user's games saved in their cartridges, as an administrator: what you change here is theirs (and in the activity log)."
          : `What your games saved in their cartridges, ${me ? "kept in your account" : "kept in this browser"}: one save for each game. ` +
              "Download one as a file other emulators read, or put such a file in its place. " +
              "(On the Nintendo 64, the Controller Paks a game used follow its cartridge's own save in that file.)",
      ),
      status,
      body,
    ),
  );
  try {
    const [cards, all, roms] = await Promise.all([
      me ? api.cards(undefined, user) : store.all("cards"),
      me ? api.cartridgeSaves(user) : ([] as CartridgeSave[]),
      user === undefined ? savedRoms() : [],
    ]);
    if (user !== undefined) title.textContent = `Saves of ${(await api.users()).find((u) => u.id === user)?.name ?? `user ${user}`}`;
    const suffix = user === undefined ? "" : `/${user}`;
    const counted = me ? all : roms;
    tabs.replaceChildren(
      shell.consoleTabs("saves", platform, (c) => (isCartridgeConsole(c) ? counted : cards).filter((x) => x.console === c).length, suffix),
    );
    // (One that no list knows goes with the consoles that are shown first.)
    const mine = all.filter((s) => (s.console ?? "gb") === platform);
    const here = roms.filter((r) => r.console === platform);
    const local = (r: store.LocalRom) =>
      cartridgeBox(
        { key: r.hash, console: r.known ? r.console : null, title: r.title, tags: [], page: me ? null : `#/game/local-${r.hash}` },
        localRomSave(r, null, { size: r.save!.length, changed: reload }),
        me
          ? h(
              "button.ghost.small-button",
              {
                title: "In place of the game's save in your account, if it has one (this one stays here until you delete it)",
                onclick: () => void api.uploadCartridgeSave(r.hash, r.save!.slice().buffer).then(reload, fail),
              },
              "Copy to my account",
            )
          : null,
      );
    const listed = mine.map((s) =>
      cartridgeBox(
        {
          key: s.key,
          console: s.console as Console | null,
          title: s.title ?? "A cartridge Texel does not know",
          tags: s.tags,
          page: s.game && user === undefined ? `#/game/${s.game}` : null,
        },
        listedSave(s, user, reload),
      ),
    );
    const none = h("p.muted", {}, "No game saved here yet.");
    body.replaceChildren(
      ...(me
        ? [
            ...(listed.length ? listed : [none]),
            ...(here.length
              ? [
                  h("h2", {}, "In this browser"),
                  h("p.muted.small", {}, "From games played here without an account."),
                  ...here.map(local),
                ]
              : []),
          ]
        : here.length
          ? here.map(local)
          : [none]),
    );
  } catch (e) {
    body.replaceChildren();
    fail(e);
  }
}

/** A console's saves: memory cards, or its cartridges'. */
export const renderSaves = (shell: Shell, platform: Console, owner?: number) =>
  void (isCartridgeConsole(platform) ? renderCartridges(shell, platform, owner) : renderCards(shell, platform, owner));
