// "Your discs": games from the player's own computer (for visitors without
// an account, and users alike). The discs chosen in this browser, each with
// its BIOS and memory cards; the BIOS files of the player's own; the memory
// cards kept in this browser, with import and export. Everything here stays
// in the browser (see local-store.ts).

import { api, type Bios, type Console } from "./api";
import { h } from "./dom";
import { assemble, chooseFiles, describe, type DiscFiles, reopen, sizeText } from "./local-disc";
import * as store from "./local-store";
import type { LocalCard, LocalDisc } from "./local-store";
import { biosName } from "./meta";

/** What the page needs from main.ts. */
export interface LocalShell {
  app: HTMLElement;
  header: () => Node;
  consoleTabs: (active: Console) => HTMLElement;
  /** The library's BIOSes (signed-in users), by console. */
  libraryBios: (c: Console) => Bios[];
  /** Plays a disc, its files open. */
  play: (disc: LocalDisc, files: DiscFiles) => void;
}

/** A card image's size: the PlayStation's, the PS2's (with its ECC). */
export const CARD_SIZE: Record<Console, number> = { ps1: 128 * 1024, ps2: 8_650_752 };
/** A BIOS image's size. */
const BIOS_SIZE: Record<Console, number> = { ps1: 512 * 1024, ps2: 4 * 1024 * 1024 };
const CARD_EXT: Record<Console, string> = { ps1: ".mcd", ps2: ".ps2" };
const CONSOLE_NAME: Record<Console, string> = { ps1: "PlayStation", ps2: "PlayStation 2" };

/** A BIOS choice, as kept: `server:<id>` (the server's, open-source or the
 * library's) or `local:<hash>` (the player's own file). */
export type BiosChoice = string;

let openBios: Promise<Bios[]> | null = null;

/** The server's open-source BIOSes (asked once a page load). */
export function openBioses(): Promise<Bios[]> {
  openBios ??= api.openBios().catch(() => {
    openBios = null;
    return [];
  });
  return openBios;
}

const DEFAULT_KEY = (c: Console) => `texel.localBios.${c}`;

/** The BIOS choices for a console: the server's (open-source, and the
 * library's for users), then the player's own. */
export async function biosChoices(shell: Pick<LocalShell, "libraryBios">, c: Console): Promise<{ value: BiosChoice; label: string }[]> {
  const open = (await openBioses()).filter((b) => b.console === c);
  const library = shell.libraryBios(c).filter((b) => !open.some((o) => o.id === b.id));
  const own = (await store.all("bioses").catch(() => [])).filter((b) => b.console === c);
  return [
    ...open.map((b) => ({ value: `server:${b.id}`, label: `${biosName(b)} (open source)` })),
    ...library.map((b) => ({ value: `server:${b.id}`, label: `${biosName(b)} (library)` })),
    ...own.map((b) => ({ value: `local:${b.hash}`, label: `${b.name} (your file)` })),
  ];
}

/** The BIOS a disc plays with: its own choice if still there, else the
 * console's last one, else the first. */
export async function biosFor(shell: Pick<LocalShell, "libraryBios">, disc: LocalDisc): Promise<BiosChoice | null> {
  const choices = (await biosChoices(shell, disc.console)).map((c) => c.value);
  let fallback: string | null = null;
  try {
    fallback = localStorage.getItem(DEFAULT_KEY(disc.console));
  } catch {
    // No storage: the first.
  }
  return [disc.bios, fallback].find((c) => c && choices.includes(c)) ?? choices[0] ?? null;
}

function rememberBios(c: Console, choice: BiosChoice) {
  try {
    localStorage.setItem(DEFAULT_KEY(c), choice);
  } catch {
    // Private mode: not remembered.
  }
}

/** The memory cards a disc plays with: its own choice, else this
 * console's first card in slot 1. */
export function cardsOf(disc: LocalDisc, cards: LocalCard[]): [string | null, string | null] {
  return disc.cards ?? [cards.find((c) => c.console === disc.console)?.id ?? null, null];
}

/** Saves bytes as a file. */
function download(bytes: Uint8Array, name: string) {
  const url = URL.createObjectURL(new Blob([bytes as Uint8Array<ArrayBuffer>]));
  const a = h("a", { href: url, download: name });
  a.click();
  setTimeout(() => URL.revokeObjectURL(url), 10_000);
}

/** One file the player chooses. */
function chooseOne(accept: string): Promise<File | null> {
  return new Promise((resolve) => {
    const input = h("input", { type: "file", accept }) as HTMLInputElement;
    input.onchange = () => resolve(input.files?.[0] ?? null);
    input.oncancel = () => resolve(null);
    input.click();
  });
}

/** Adds a BIOS file of the player's own (its console from its size). */
export async function addBios(expect?: Console): Promise<store.LocalBios | null> {
  const file = await chooseOne(".bin,.rom,.bios,*");
  if (!file) return null;
  const console = (Object.keys(BIOS_SIZE) as Console[]).find((c) => BIOS_SIZE[c] === file.size);
  if (!console || (expect && console !== expect)) {
    throw new Error(
      `${file.name} is not a ${expect ? CONSOLE_NAME[expect] : "PlayStation or PlayStation 2"} BIOS: ` +
        `those are ${expect ? `${BIOS_SIZE[expect] / 1024} KiB` : "512 KiB or 4 MiB"}.`,
    );
  }
  const bytes = new Uint8Array(await file.arrayBuffer());
  const bios: store.LocalBios = { hash: await store.sha256(bytes), name: file.name, console, bytes, addedAt: Date.now() };
  await store.put("bioses", bios);
  store.keep();
  return bios;
}

/** A fresh memory card kept in the browser. */
export async function newCard(c: Console, name?: string): Promise<LocalCard> {
  const count = (await store.all("cards")).filter((x) => x.console === c).length;
  const card: LocalCard = { id: crypto.randomUUID(), name: name ?? `Memory card ${count + 1}`, console: c, bytes: null, updatedAt: Date.now() };
  await store.put("cards", card);
  store.keep();
  return card;
}

export async function renderLocal(shell: LocalShell, c: Console) {
  const error = h("p.error", { hidden: true, role: "alert" });
  const fail = (e: unknown) => {
    error.textContent = e instanceof Error ? e.message : String(e);
    error.hidden = false;
  };
  const discsList = h("div.local-discs");
  const biosesList = h("div.local-list");
  const cardsList = h("div.local-list");
  const busy = h("span.muted.small", { hidden: true }, "Reading the disc…");

  const choose = h(
    "button.primary",
    {
      onclick: () => {
        error.hidden = true;
        void (async () => {
          const chosen = await chooseFiles();
          if (!chosen) return;
          busy.hidden = false;
          try {
            const files = await assemble(chosen.files, chosen.handles);
            const disc = await describe(files);
            const known = await store.get("discs", disc.hash).catch(() => undefined);
            const kept = known ? { ...known, handles: disc.handles ?? known.handles, names: disc.names, cue: disc.cue } : disc;
            await store.put("discs", kept);
            store.keep();
            shell.play(kept, files);
          } finally {
            busy.hidden = true;
          }
        })().catch(fail);
      },
    },
    "Choose a disc…",
  );

  const renderDiscs = async () => {
    const discs = (await store.all("discs")).filter((d) => d.console === c).sort((a, b) => (b.playedAt ?? b.addedAt) - (a.playedAt ?? a.addedAt));
    const bioses = await biosChoices(shell, c);
    const cards = (await store.all("cards")).filter((x) => x.console === c);
    if (!discs.length) {
      discsList.replaceChildren(h("p.muted", {}, `No ${CONSOLE_NAME[c]} disc chosen in this browser yet.`));
      return;
    }
    discsList.replaceChildren(
      ...(await Promise.all(
        discs.map(async (d) => {
          const bios = await biosFor(shell, d);
          const biosSelect = h(
            "select",
            {
              "aria-label": "BIOS",
              onchange: (e: Event) => {
                const v = (e.target as HTMLSelectElement).value;
                rememberBios(c, v);
                void store.update("discs", d.hash, (x) => (x.bios = v));
              },
            },
            ...(bioses.length
              ? bioses.map((b) => h("option", { value: b.value, selected: b.value === bios }, b.label))
              : [h("option", { value: "" }, "No BIOS: add one below")]),
          );
          const slots = cardsOf(d, cards);
          const cardSelect = (slot: 0 | 1) =>
            h(
              "select",
              {
                "aria-label": `Memory card ${slot + 1}`,
                onchange: (e: Event) => {
                  const v = (e.target as HTMLSelectElement).value || null;
                  void store.update("discs", d.hash, (x) => {
                    const now: [string | null, string | null] = [...(x.cards ?? slots)];
                    now[slot] = v;
                    x.cards = now;
                  });
                },
              },
              h("option", { value: "", selected: !slots[slot] }, "A blank card, not kept"),
              ...cards.map((k) => h("option", { value: k.id, selected: slots[slot] === k.id }, k.name)),
            );
          const play = h(
            "button.primary",
            {
              disabled: !bioses.length,
              onclick: () => {
                error.hidden = true;
                void reopen(d).then((files) => files && shell.play(d, files), fail);
              },
            },
            "Play",
          );
          const forget = h(
            "button.ghost.small-button",
            {
              title: "Forget this disc in this browser (its files stay on your computer; its save states go).",
              onclick: () => {
                if (!confirm(`Forget "${d.title}" and its save states in this browser?`)) return;
                void (async () => {
                  for (const s of await store.statesOf(d.hash)) await store.remove("states", s.key);
                  await store.remove("discs", d.hash);
                  await renderDiscs();
                })().catch(fail);
              },
            },
            "Forget",
          );
          return h(
            "div.local-disc",
            {},
            h(
              "div.local-disc-head",
              {},
              h("strong", {}, d.title),
              h("span.muted.small", {}, [d.serial, sizeText(d.size), d.names.length > 1 ? `${d.names.length} files` : d.names[0]].filter(Boolean).join(" · ")),
            ),
            h("label.local-field", {}, h("span", {}, "BIOS"), biosSelect),
            h("label.local-field", {}, h("span", {}, "Slot 1"), cardSelect(0)),
            h("label.local-field", {}, h("span", {}, "Slot 2"), cardSelect(1)),
            h("div.local-actions", {}, play, forget),
          );
        }),
      )),
    );
  };

  const renderBioses = async () => {
    const own = (await store.all("bioses")).filter((b) => b.console === c);
    const open = (await openBioses()).filter((b) => b.console === c);
    biosesList.replaceChildren(
      ...open.map((b) =>
        h("div.local-row", {}, h("span", {}, biosName(b)), h("span.muted.small", {}, "open source, from the server: always there")),
      ),
      ...own.map((b) =>
        h(
          "div.local-row",
          {},
          h("span", {}, b.name),
          h("span.muted.small", {}, "your file, kept in this browser"),
          h(
            "button.ghost.small-button",
            {
              onclick: () => {
                if (!confirm(`Remove ${b.name} from this browser?`)) return;
                void store.remove("bioses", b.hash).then(() => Promise.all([renderBioses(), renderDiscs()]), fail);
              },
            },
            "Remove",
          ),
        ),
      ),
      ...(open.length || own.length ? [] : [h("p.muted", {}, "No BIOS yet: add a file of yours.")]),
    );
  };

  const renderCards = async () => {
    const cards = (await store.all("cards")).filter((x) => x.console === c).sort((a, b) => a.name.localeCompare(b.name));
    cardsList.replaceChildren(
      ...cards.map((k) =>
        h(
          "div.local-row",
          {},
          h(
            "input.local-name",
            {
              value: k.name,
              maxLength: 40,
              "aria-label": "Card name",
              onchange: (e: Event) => {
                const name = (e.target as HTMLInputElement).value.trim();
                if (name) void store.update("cards", k.id, (x) => (x.name = name)).then(renderDiscs, fail);
              },
            },
          ),
          h("span.muted.small", {}, k.bytes ? `saved ${new Date(k.updatedAt).toLocaleString()}` : "fresh: nothing saved yet"),
          h(
            "button.ghost.small-button",
            {
              disabled: !k.bytes,
              onclick: () => k.bytes && download(k.bytes, `${k.name}${CARD_EXT[c]}`),
            },
            "Export",
          ),
          h(
            "button.ghost.small-button",
            {
              onclick: () => {
                if (!confirm(`Delete "${k.name}" and every save on it?`)) return;
                void store.remove("cards", k.id).then(() => Promise.all([renderCards(), renderDiscs()]), fail);
              },
            },
            "Delete",
          ),
        ),
      ),
      ...(cards.length ? [] : [h("p.muted", {}, "No memory card in this browser yet: games save on a blank one, not kept, until you add one.")]),
    );
  };

  const importCard = async () => {
    const file = await chooseOne(`${CARD_EXT[c]},.mcr,.mc,.bin,.ps2,*`);
    if (!file) return;
    if (file.size !== CARD_SIZE[c]) {
      throw new Error(`${file.name} is not a ${CONSOLE_NAME[c]} memory card image: those are ${CARD_SIZE[c].toLocaleString()} bytes.`);
    }
    const card = await newCard(c, file.name.replace(/\.[^.]+$/, ""));
    card.bytes = new Uint8Array(await file.arrayBuffer());
    await store.put("cards", card);
    await Promise.all([renderCards(), renderDiscs()]);
  };

  shell.app.replaceChildren(
    shell.header(),
    h(
      "main.page.local-page",
      {},
      h("h1", {}, "Your discs"),
      shell.consoleTabs(c),
      h(
        "p.muted",
        {},
        "Play a disc image from your computer: a CUE sheet with its BIN files, or an ISO. It stays on your computer: " +
          "the browser reads it as the game runs. Its memory cards and save states stay in this browser.",
      ),
      h("div.local-choose", {}, choose, busy),
      error,
      discsList,
      h("h2", {}, "BIOS"),
      h(
        "p.muted.small",
        {},
        `The console's own program. The open-source one is free to use; most games run better with a ${CONSOLE_NAME[c]}'s own, ` +
          "dumped from a console you own.",
      ),
      biosesList,
      h(
        "button.ghost",
        {
          onclick: () => {
            error.hidden = true;
            // The file just added becomes this console's BIOS.
            void addBios(c).then((b) => {
              if (b) rememberBios(c, `local:${b.hash}`);
              return Promise.all([renderBioses(), renderDiscs()]);
            }, fail);
          },
        },
        "Add a BIOS file…",
      ),
      h("h2", {}, "Memory cards"),
      cardsList,
      h(
        "div.local-actions",
        {},
        h("button.ghost", { onclick: () => void newCard(c).then(() => Promise.all([renderCards(), renderDiscs()]), fail) }, "New card"),
        h("button.ghost", { onclick: () => void importCard().catch(fail) }, "Import a card…"),
      ),
    ),
  );
  await Promise.all([renderDiscs(), renderBioses(), renderCards()]).catch(fail);
}
