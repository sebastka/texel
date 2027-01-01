// Discs, BIOS files and memory cards from the player's own computer, for
// the Games, BIOS and memory cards pages (visitors without an account see
// only these; users see them beside the library): adding a disc, a disc's
// BIOS and (visitors') cards, the BIOS files of the player's own, the
// memory cards kept in this browser with import and export. Discs and BIOS
// files never leave the computer (see local-store.ts).

import { api, type Bios, type CardSave, type DiscConsole } from "./api";
import { confirmButton, savesList, size } from "./cards";
import { h } from "./dom";
import { assemble, chooseFiles, describe, type DiscFiles, openArchive } from "./local-disc";
import * as store from "./local-store";
import type { LocalCard, LocalDisc } from "./local-store";
import { biosName } from "./meta";
import { checkUpdated } from "./updated";

/** What these need from main.ts. */
export interface LocalShell {
  /** The library's BIOSes (signed-in users), by console. */
  libraryBios: (c: DiscConsole) => Bios[];
  /** Plays a disc, its files open. */
  play: (disc: LocalDisc, files: DiscFiles) => void;
}

/** A card image's size: the PlayStation's, the PS2's (with its ECC). */
export const CARD_SIZE: Record<DiscConsole, number> = { ps1: 128 * 1024, ps2: 8_650_752 };
/** A BIOS image's size. */
const BIOS_SIZE: Record<DiscConsole, number> = { ps1: 512 * 1024, ps2: 4 * 1024 * 1024 };
const CARD_EXT: Record<DiscConsole, string> = { ps1: ".mcd", ps2: ".ps2" };
const CONSOLE_NAME: Record<DiscConsole, string> = { ps1: "PlayStation", ps2: "PlayStation 2" };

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

const DEFAULT_KEY = (c: DiscConsole) => `texel.localBios.${c}`;

/** The BIOS choices for a console: the server's (open-source, and the
 * library's for users), then the player's own. */
export async function biosChoices(shell: Pick<LocalShell, "libraryBios">, c: DiscConsole): Promise<{ value: BiosChoice; label: string }[]> {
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

function rememberBios(c: DiscConsole, choice: BiosChoice) {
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

/** A local disc's cover (its serial's, from the server), hidden when
 * there is none. */
export function coverImage(platform: DiscConsole, serial: string): HTMLElement {
  const img = h("img.local-cover", { src: api.catalogImage(platform, serial), alt: "", loading: "lazy" }) as HTMLImageElement;
  // (No picture: a 204, an error for an <img> too.)
  img.onerror = () => img.remove();
  return img;
}

/** A progress line for long steps (a zip opened the first time). */
export function progressLine(el: HTMLElement): (done: number) => void {
  return (done) => {
    el.hidden = false;
    el.textContent = `Opening the zip the first time (once): ${Math.round(done * 100)}%`;
  };
}

/** The files module (cards' saves), loaded once when needed. */
let filesModule: Promise<typeof import("./wasm/texel_web_files.js")> | null = null;
function cardTools() {
  filesModule ??= import("./wasm/texel_web_files.js").then(async (m) => {
    await m.default();
    return m;
  });
  filesModule.catch(() => void checkUpdated());
  return filesModule;
}

/** What is on a local card (a fresh one: what a new card holds). */
interface CardContents {
  formatted: boolean;
  saves: CardSave[];
  free: number;
  capacity: number;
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
export async function addBios(expect?: DiscConsole): Promise<store.LocalBios | null> {
  const file = await chooseOne(".bin,.rom,.bios,*");
  if (!file) return null;
  const console = (Object.keys(BIOS_SIZE) as DiscConsole[]).find((c) => BIOS_SIZE[c] === file.size);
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
export async function newCard(c: DiscConsole, name?: string): Promise<LocalCard> {
  const count = (await store.all("cards")).filter((x) => x.console === c).length;
  const card: LocalCard = { id: crypto.randomUUID(), name: name ?? `Memory card ${count + 1}`, console: c, bytes: null, updatedAt: Date.now() };
  await store.put("cards", card);
  store.keep();
  return card;
}

/** "Add a disc from this computer…": reads the disc chosen (and the other
 * discs of the same file), keeps it in this browser, and plays it. */
export function addDiscButton(shell: Pick<LocalShell, "play">, fail: (e: unknown) => void): HTMLElement {
  const busy = h("span.muted.small", { hidden: true }, "Reading the disc…");
  const progress = progressLine(busy);
  const button = h(
    "button.ghost",
    {
      title: "A CUE sheet with its BIN files, an ISO, a CHD, a PBP, a zip, or a PlayStation program (EXE: homebrew, Net Yaroze games). It stays on your computer: the browser reads it as the game runs.",
      onclick: () => {
        void (async () => {
          const chosen = await chooseFiles();
          if (!chosen) return;
          busy.textContent = "Reading the disc…";
          busy.hidden = false;
          try {
            const files = await assemble(chosen.files, chosen.handles, progress);
            const kept = await keepDisc(await describe(files));
            // A file holding several discs: the others listed too.
            for (let k = 1; files.archive && k < files.archive.discs; k++) {
              busy.textContent = `Reading disc ${k + 1} of ${files.archive.discs}…`;
              await keepDisc(await describe(await openArchive(files.files[0]!, files.handles?.[0], k, [], progress)));
            }
            store.keep();
            shell.play(kept, files);
          } finally {
            busy.hidden = true;
          }
        })().catch(fail);
      },
    },
    "Add a disc from this computer…",
  );
  return h("span.local-choose", {}, button, busy);
}

/** A disc's record kept (one chosen again keeps its BIOS, cards...). */
async function keepDisc(disc: LocalDisc) {
  const known = await store.get("discs", disc.hash).catch(() => undefined);
  const kept = known ? { ...known, ...disc, addedAt: known.addedAt, playedAt: known.playedAt, bios: known.bios, cards: known.cards } : disc;
  await store.put("discs", kept);
  return kept;
}

/** The discs chosen in this browser for a console, last played first. */
export async function localDiscs(c: DiscConsole): Promise<LocalDisc[]> {
  return (await store.all("discs").catch(() => [] as LocalDisc[]))
    .filter((d) => d.console === c)
    .sort((a, b) => (b.playedAt ?? b.addedAt) - (a.playedAt ?? a.addedAt));
}

/** A disc's BIOS choice: a select, saved with the disc and as the
 * console's choice. */
export async function discBiosSelect(shell: Pick<LocalShell, "libraryBios">, d: LocalDisc, changed: (choice: BiosChoice) => void = () => undefined) {
  const bioses = await biosChoices(shell, d.console);
  const bios = await biosFor(shell, d);
  return h(
    "select",
    {
      "aria-label": "BIOS",
      onchange: (e: Event) => {
        const v = (e.target as HTMLSelectElement).value;
        rememberBios(d.console, v);
        void store.update("discs", d.hash, (x) => (x.bios = v));
        changed(v);
      },
    },
    ...(bioses.length
      ? bioses.map((b) => h("option", { value: b.value, selected: b.value === bios }, b.label))
      : [h("option", { value: "" }, "No BIOS: add one on the BIOS page")]),
  ) as HTMLSelectElement;
}

/** A disc's memory cards in this browser (visitors'): a select per slot. */
export async function discCardSelects(d: LocalDisc): Promise<HTMLElement[]> {
  const cards = (await store.all("cards").catch(() => [] as LocalCard[])).filter((x) => x.console === d.console);
  const slots = cardsOf(d, cards);
  const select = (slot: 0 | 1) =>
    h(
      "label.local-field",
      {},
      h("span", {}, `Slot ${slot + 1}`),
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
      ),
    );
  return [select(0), select(1)];
}

/** Forgets a disc in this browser (its files stay on the computer), with
 * the save states kept here for it. */
export async function forgetDisc(d: LocalDisc) {
  for (const s of await store.statesOf(d.hash)) await store.remove("states", s.key);
  await store.remove("discs", d.hash);
}

/** The BIOS page's part: the BIOS files of the player's own kept in this
 * browser, with "Add a BIOS file…"; and with `showOpen` the server's
 * open-source BIOSes (visitors', who see no library). */
export function localBiosSection(c: DiscConsole, fail: (e: unknown) => void, changed: () => void = () => undefined, showOpen = true) {
  const list = h("div.local-list");
  const refresh = async (): Promise<void> => {
    const own = (await store.all("bioses")).filter((b) => b.console === c);
    const open = showOpen ? (await openBioses()).filter((b) => b.console === c) : [];
    list.replaceChildren(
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
                void store.remove("bioses", b.hash).then(() => (changed(), refresh()), fail);
              },
            },
            "Remove",
          ),
        ),
      ),
      ...(open.length || own.length ? [] : [h("p.muted", {}, showOpen ? "No BIOS yet: add a file of yours." : "No BIOS file of yours in this browser.")]),
    );
  };

  const add = h(
    "button.ghost",
    {
      onclick: () => {
        // The file just added becomes this console's BIOS.
        void addBios(c).then((b) => {
          if (b) rememberBios(c, `local:${b.hash}`);
          changed();
          return refresh();
        }, fail);
      },
    },
    "Add a BIOS file…",
  );
  const element = h("div.local-section", {}, list, add);
  void refresh().catch(fail);
  return { element, refresh };
}

/** The memory cards page's part: the cards kept in this browser, their
 * saves (copied, moved, deleted), new ones, import and export; `extra`,
 * actions of a card's row (a user's "Copy to my account"). */
export function localCardsSection(
  c: DiscConsole,
  fail: (e: unknown) => void,
  changed: () => void = () => undefined,
  extra: (k: LocalCard) => Node | null = () => null,
  actions = true,
) {
  const list = h("div.local-list");
  const refresh = async (): Promise<void> => {
    const cards = (await store.all("cards")).filter((x) => x.console === c).sort((a, b) => a.name.localeCompare(b.name));
    const tools = await cardTools().catch(() => null);
    const ps2 = c === "ps2";
    /** A card's image, a fresh one's as a new card is. */
    const image = (k: LocalCard) => k.bytes ?? tools?.cardBlank(ps2) ?? null;
    const contents = (k: LocalCard): CardContents | string | null => {
      if (!tools || !k.bytes) return null;
      try {
        return JSON.parse(tools.cardList(ps2, k.bytes)) as CardContents;
      } catch (e) {
        return e instanceof Error ? e.message : String(e);
      }
    };
    const write = async (id: string, bytes: Uint8Array) => {
      await store.update("cards", id, (x) => ((x.bytes = bytes), (x.updatedAt = Date.now())));
    };
    const act = (what: () => Promise<void>) => {
            void what().then(refresh, fail);
    };
    const saveRow = (k: LocalCard, save: CardSave, icon: HTMLElement) => {
      const others = cards.filter((o) => o.id !== k.id);
      const target = h("select", { "aria-label": "Destination card" }, ...others.map((o) => h("option", { value: o.id }, o.name)));
      const copy = (move: boolean) => () =>
        act(async () => {
          const to = others.find((o) => o.id === target.value);
          const from = k.bytes;
          const dest = to && image(to);
          if (!tools || !to || !from || !dest) return;
          await write(to.id, tools.cardCopy(ps2, from, save.id, dest));
          if (move) await write(k.id, tools.cardDelete(ps2, from, save.id));
        });
      const form = h(
        "div.copy-form",
        { hidden: true },
        ...(others.length
          ? [target, h("button.ghost.small-button", { onclick: copy(false) }, "Copy"), h("button.ghost.small-button", { onclick: copy(true) }, "Move")]
          : [h("span.muted.small", {}, "Add another card to copy it to.")]),
      );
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
          confirmButton("Delete", () =>
            act(async () => {
              if (k.bytes && tools) await write(k.id, tools.cardDelete(ps2, k.bytes, save.id));
            }),
          ),
        ),
        form,
      );
    };
    list.replaceChildren(
      ...cards.map((k) => {
        const what = contents(k);
        const summary =
          typeof what === "string"
            ? what
            : what && !what.formatted
              ? "not formatted: a game formats it"
              : what
                ? `${what.saves.length} save${what.saves.length === 1 ? "" : "s"}, ${size(what.free)} free of ${size(what.capacity)}`
                : null;
        return h(
          "div.local-card",
          {},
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
                if (name) void store.update("cards", k.id, (x) => (x.name = name)).then(changed, fail);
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
          extra(k),
          h(
            "button.ghost.small-button",
            {
              onclick: () => {
                if (!confirm(`Delete "${k.name}" and every save on it?`)) return;
                void store.remove("cards", k.id).then(() => (changed(), refresh()), fail);
              },
            },
            "Delete",
          ),
          ),
          summary ? h("div.muted.small", {}, summary) : null,
          typeof what === "object" && what?.saves.length ? savesList(what.saves, (s, i) => saveRow(k, s, i), async () => tools?.cardIcons(k.bytes!) ?? new Uint8Array()) : null,
        );
      }),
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
    changed();
    await refresh();
  };

  const element = h(
    "div.local-section",
    {},
    list,
    h(
      "div.local-actions",
      { hidden: !actions },
      h("button.ghost", { onclick: () => void newCard(c).then(() => (changed(), refresh()), fail) }, "New card"),
      h("button.ghost", { onclick: () => void importCard().catch(fail) }, "Import a card…"),
    ),
  );
  void refresh().catch(fail);
  return { element, refresh };
}
