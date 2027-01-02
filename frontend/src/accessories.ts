// What plugs into a cartridge's console, in the player: other consoles on
// the link cable, the printer, a camera, a light gun, and cheat codes. A button of the
// player's bar opens the panel.

import { h } from "./dom";
import { PORTS, type EnabledCode, type Pak, type Pointer } from "./protocol";

/** A cartridge another console may have. */
export interface Choice {
  id: string;
  title: string;
}

export interface AccessoriesParts {
  /** The game's id, for its codes to be found again. */
  game: string;
  /** The cartridges to link a console with. */
  cartridges: () => Promise<Choice[]>;
  /** Empty: a console without one. */
  link: (id: string) => void;
  /** Wireless adapters in place of the cable, or not. */
  setWireless: (on: boolean) => void;
  /** A file of cards for the e-Reader, or a picture as a PGM. */
  showCards: (name: string, file: Uint8Array) => void;
  /** One of `LinkState.consoles`. */
  unlink: (id: number) => void;
  plugPrinter: (on: boolean) => void;
  seen: (view: Uint8Array<ArrayBuffer>) => void;
  setCodes: (codes: EnabledCode[]) => void;
  /** Which codes the console takes, for people; one, as an example. */
  codes: { kinds: string; example: string };
  setLight: (light: number) => void;
  plugGun: (on: boolean) => void;
  pointWith: (pointer: Pointer | null) => void;
  setPak: (port: number, pak: Pak) => void;
}

/** The link cable, as the page knows it. */
export interface LinkState {
  text: string;
  /** Those linked, or about to be: whose, and with what; whether this player
   * may take them away. */
  consoles: { id: number; text: string; may: boolean }[];
  /** This player may link one more. */
  more: boolean;
}

// --- Codes -----------------------------------------------------------------

interface KeptCode {
  name: string;
  body: string;
}

const codesKey = (game: string) => `texel.codes.${game}`;

function keptCodes(game: string): KeptCode[] {
  try {
    const all = JSON.parse(localStorage.getItem(codesKey(game)) ?? "[]") as unknown;
    return Array.isArray(all) ? all.filter((c): c is KeptCode => typeof c?.name === "string" && typeof c?.body === "string") : [];
  } catch {
    return [];
  }
}

function keepCodes(game: string, codes: KeptCode[]) {
  try {
    if (codes.length) localStorage.setItem(codesKey(game), JSON.stringify(codes));
    else localStorage.removeItem(codesKey(game));
  } catch {
    // Private mode: for this session.
  }
}

/** The codes the player types, kept with the game in this browser; none on
 * when it starts. */
function codesSection(game: string, { kinds, example }: AccessoriesParts["codes"], set: (codes: EnabledCode[]) => void) {
  const codes = keptCodes(game);
  const on = new Set<KeptCode>();
  const refused = new Map<string, string>();
  let locked = false;
  const list = h("ul.accessory-codes");
  const name = h("input", { placeholder: "Name (infinite lives…)", maxLength: 60, "aria-label": "The code's name" }) as HTMLInputElement;
  // (Of several lines: pasted codes come in rows.)
  const body = h("textarea", {
    placeholder: example,
    maxLength: 4000,
    rows: 1,
    "aria-label": "The code",
    spellcheck: false,
    oninput: () => fit(),
    onkeydown: (e: KeyboardEvent) => {
      if (e.key !== "Enter" || e.shiftKey || e.isComposing) return;
      e.preventDefault();
      form.requestSubmit();
    },
  }) as HTMLTextAreaElement;
  const fit = () => (body.rows = Math.min(8, body.value.split("\n").length));
  const apply = () => {
    for (const c of on) refused.delete(c.name);
    set([...on].map((c) => ({ name: c.name, body: c.body, activation: "" })));
  };
  const render = () => {
    list.replaceChildren(
      ...codes.map((c) => {
        const box = h("input", {
          type: "checkbox",
          checked: on.has(c),
          disabled: locked,
          onchange: () => {
            if (box.checked) on.add(c);
            else on.delete(c);
            apply();
            render();
          },
        }) as HTMLInputElement;
        const why = refused.get(c.name);
        return h(
          "li",
          {},
          h("label.check", {}, box, h("span", {}, c.name), h("code", {}, c.body)),
          h(
            "button.ghost.small-button",
            {
              disabled: locked,
              onclick: () => {
                codes.splice(codes.indexOf(c), 1);
                refused.delete(c.name);
                if (on.delete(c)) apply();
                keepCodes(game, codes);
                render();
              },
            },
            "Remove",
          ),
          why ? h("span.error.small", {}, `Refused: ${why}`) : null,
        );
      }),
    );
  };
  const form = h(
    "form.accessory-add",
    {
      onsubmit: (e: Event) => {
        e.preventDefault();
        const text = body.value.trim().replace(/\s+/g, " ");
        if (!text || locked) return;
        // (Names tell them apart.)
        let called = name.value.trim() || text;
        while (codes.some((c) => c.name === called)) called += "′";
        const code = { name: called, body: text };
        codes.push(code);
        on.add(code);
        keepCodes(game, codes);
        name.value = body.value = "";
        fit();
        apply();
        render();
      },
    },
    name,
    body,
    h("button.ghost.small-button", { type: "submit" }, "Add"),
  );
  render();
  return {
    element: h(
      "section.accessory",
      {},
      h("h3", {}, "Cheat codes"),
      h("p.muted.small", {}, `${kinds} codes. They stay in this browser with the game, off when it starts.`),
      list,
      form,
    ),
    refused(why: [string, string][]) {
      for (const [called, reason] of why) {
        refused.set(called, reason);
        for (const c of on) if (c.name === called) on.delete(c);
      }
      render();
    },
    lock(now: boolean) {
      if (now === locked) return;
      locked = now;
      if (now && on.size) {
        on.clear();
        apply();
      }
      form.hidden = now;
      render();
    },
  };
}

// --- The camera --------------------------------------------------------------

/** What the Game Boy Camera's sensor sees. */
const [SEEN_WIDTH, SEEN_HEIGHT] = [128, 112];
const SEEN_EVERY_MS = 66;

function cameraSection(seen: (view: Uint8Array<ArrayBuffer>) => void) {
  let stream: MediaStream | null = null;
  let timer = 0;
  const error = h("p.error.small", { hidden: true, role: "alert" });
  const stop = () => {
    clearInterval(timer);
    stream?.getTracks().forEach((t) => t.stop());
    stream = null;
    button.textContent = "Use my camera";
  };
  const start = async () => {
    error.hidden = true;
    if (!navigator.mediaDevices) throw new Error("This browser gives no camera here.");
    stream = await navigator.mediaDevices.getUserMedia({ video: { width: 320, height: 240, facingMode: "user" } });
    button.textContent = "Stop my camera";
    const video = document.createElement("video");
    video.muted = true;
    video.playsInline = true;
    video.srcObject = stream;
    await video.play();
    const canvas = new OffscreenCanvas(SEEN_WIDTH, SEEN_HEIGHT);
    const ctx = canvas.getContext("2d", { willReadFrequently: true })!;
    timer = window.setInterval(() => {
      const [w, h] = [video.videoWidth, video.videoHeight];
      if (!w || !h) return;
      // The middle of the picture, as large as the sensor's shape allows.
      const times = Math.min(w / SEEN_WIDTH, h / SEEN_HEIGHT);
      const [sw, sh] = [SEEN_WIDTH * times, SEEN_HEIGHT * times];
      ctx.drawImage(video, (w - sw) / 2, (h - sh) / 2, sw, sh, 0, 0, SEEN_WIDTH, SEEN_HEIGHT);
      const { data } = ctx.getImageData(0, 0, SEEN_WIDTH, SEEN_HEIGHT);
      const view = new Uint8Array(SEEN_WIDTH * SEEN_HEIGHT);
      for (let k = 0; k < view.length; k++) view[k] = (data[4 * k]! * 77 + data[4 * k + 1]! * 150 + data[4 * k + 2]! * 29) >> 8;
      seen(view);
    }, SEEN_EVERY_MS);
  };
  const button = h(
    "button.ghost.small-button",
    {
      onclick: () => {
        if (stream) stop();
        else
          start().catch((e: unknown) => {
            stop();
            error.textContent = e instanceof Error ? e.message : String(e);
            error.hidden = false;
          });
      },
    },
    "Use my camera",
  );
  window.addEventListener("hashchange", stop, { once: true });
  return h(
    "section.accessory",
    {},
    h("h3", {}, "Camera"),
    h("p.muted.small", {}, "The cartridge takes its pictures with your computer's camera. They go nowhere but into the game."),
    button,
    error,
  );
}

// --- The sun ------------------------------------------------------------------

/** For the cartridges with a sensor of sunlight. Locked in rooms, where it
 * stays as the host left it. */
function sunSection(set: (light: number) => void) {
  const range = h("input", { type: "range", min: "0", max: "255", value: "0", "aria-label": "How strong the sun is", oninput: () => set(Number(range.value)) }) as HTMLInputElement;
  const element = h(
    "section.accessory",
    {},
    h("h3", {}, "The sun"),
    h("p.muted.small", {}, "The cartridge feels sunlight: from night, on the left, to the sun at noon. In a room, it stays as it was."),
    range,
  );
  return {
    element,
    lock(on: boolean) {
      range.disabled = on;
    },
  };
}

// --- Cards with dot codes ---------------------------------------------------------

/** A file of cards as the console takes it: a picture as a PGM, the light of
 * the reader being red. */
async function cardFile(file: File): Promise<Uint8Array> {
  const picture = await createImageBitmap(file).catch(() => null);
  if (!picture) return new Uint8Array(await file.arrayBuffer());
  const { width, height } = picture;
  if (width * height > 64e6) throw new Error("This picture is too large: cut it down to the dot code.");
  const canvas = new OffscreenCanvas(width, height);
  const c = canvas.getContext("2d")!;
  // (What is transparent is paper.)
  c.fillStyle = "white";
  c.fillRect(0, 0, width, height);
  c.drawImage(picture, 0, 0);
  const { data } = c.getImageData(0, 0, width, height);
  const head = new TextEncoder().encode(`P5 ${width} ${height} 255\n`);
  const pgm = new Uint8Array(head.length + width * height);
  pgm.set(head);
  for (let i = 0; i < width * height; i++) pgm[head.length + i] = data[4 * i]!;
  return pgm;
}

function cardsSection(show: (name: string, file: Uint8Array) => void) {
  const told = h("p.small", { hidden: true, role: "status" });
  const say = (text: string) => {
    told.textContent = text;
    told.hidden = false;
  };
  const input = h("input", {
    type: "file",
    multiple: true,
    hidden: true,
    accept: ".raw,.bin,.pgm,image/*",
    onchange: () => {
      const files = [...(input.files ?? [])].sort((a, b) => a.name.localeCompare(b.name, undefined, { numeric: true }));
      input.value = "";
      void (async () => {
        for (const f of files) show(f.name, await cardFile(f));
      })().catch((err: unknown) => say(err instanceof Error ? err.message : String(err)));
    },
  }) as HTMLInputElement;
  const button = h("button.ghost.small-button", { type: "button", onclick: () => input.click() }, "Choose cards…") as HTMLButtonElement;
  return {
    element: h(
      "section.accessory",
      {},
      h("h3", {}, "Cards"),
      h("p.muted.small", {}, "Files of dot codes (.raw, .bin), or a picture of one strip alone, upright. They are pulled through one after the other when the e-Reader asks for a card."),
      button,
      input,
      told,
    ),
    lock(on: boolean) {
      button.disabled = on;
      button.title = on ? "In a room, its host shows the cards." : "";
    },
    taken(name: string, error: string | null) {
      say(error ? `${name}: ${error}.` : `${name}: ready.`);
    },
  };
}

// --- The light gun ----------------------------------------------------------------

const gunKey = (game: string) => `texel.zapper.${game}`;

function gunSection(game: string, plug: (on: boolean) => void) {
  let plugged = false;
  let locked = false;
  const show = () => {
    button.textContent = plugged ? "Unplug" : "Plug in";
    button.disabled = locked;
  };
  const set = (on: boolean) => {
    plugged = on;
    plug(on);
    show();
  };
  const button = h(
    "button.ghost.small-button",
    {
      onclick: () => {
        set(!plugged);
        try {
          if (plugged) localStorage.setItem(gunKey(game), "1");
          else localStorage.removeItem(gunKey(game));
        } catch {
          // Private mode: not remembered.
        }
      },
    },
    "Plug in",
  ) as HTMLButtonElement;
  return {
    element: h(
      "section.accessory",
      {},
      h("h3", {}, "Light gun"),
      h("p.muted.small", {}, "The Zapper, in the second controller's place: aim with the mouse, click to shoot (the right button shoots away from the screen)."),
      button,
    ),
    /** As it was the last time the game was played. */
    begin() {
      try {
        if (!locked && !plugged && localStorage.getItem(gunKey(game))) set(true);
      } catch {
        // Private mode.
      }
    },
    /** In a room, each player has a controller only. */
    lock(on: boolean) {
      if (on === locked) return;
      locked = on;
      if (on && plugged) set(false);
      show();
    },
  };
}

// --- The Super Nintendo's ------------------------------------------------------

const POINTERS: { pointer: Pointer | null; name: string; how: string }[] = [
  { pointer: null, name: "Controllers", how: "Some games are played with the console's mouse, or with a light gun." },
  {
    pointer: "mouse",
    name: "Mouse",
    how: "The Super NES Mouse: click the picture to play with yours, Escape lets it go. The first player's controller is then in the other port.",
  },
  {
    pointer: "scope",
    name: "Super Scope",
    how: "In the second controller's place: aim with the mouse, click to fire; the right button is the Cursor button. Start pauses, and Select switches Turbo.",
  },
  {
    pointer: "justifier",
    name: "Justifier",
    how: "In the second controller's place: aim with the mouse, click to shoot; the right button shoots away from the screen, to reload. Start is its own Start button.",
  },
];

function pointerSection(game: string, plug: (pointer: Pointer | null) => void) {
  const key = `texel.pointer.${game}`;
  let locked = false;
  let begun = false;
  /** What the game is made for, until something else is chosen. */
  let usual: Pointer | null = null;
  const how = h("p.muted.small", {});
  const options = POINTERS.map((p) => h("option", { value: p.pointer ?? "" }, p.name));
  const pick = h("select", { "aria-label": "Plugged in", onchange: () => choose() }, ...options) as HTMLSelectElement;
  const set = (pointer: Pointer | null) => {
    pick.value = pointer ?? "";
    how.textContent = POINTERS.find((p) => p.pointer === pointer)!.how;
    plug(pointer);
  };
  const choose = () => {
    const pointer = POINTERS.find((p) => (p.pointer ?? "") === pick.value)!.pointer;
    set(pointer);
    try {
      if (pointer === usual) localStorage.removeItem(key);
      else localStorage.setItem(key, pointer ?? "none");
    } catch {
      // Private mode: not remembered.
    }
  };
  /** As it was the last time the game was played. */
  const again = () => {
    let kept: string | null = null;
    try {
      kept = localStorage.getItem(key);
    } catch {
      // Private mode.
    }
    set(kept === null ? usual : (POINTERS.find((p) => p.pointer === kept)?.pointer ?? null));
  };
  return {
    element: h("section.accessory", {}, h("h3", {}, "Mouse and light guns"), how, pick),
    begin(madeFor: Pointer | null) {
      usual = madeFor;
      begun = true;
      if (!locked) again();
    },
    /** In a room, each player has a controller only. */
    lock(on: boolean) {
      if (on === locked) return;
      locked = pick.disabled = on;
      if (!begun) return;
      if (on) set(null);
      else again();
    },
  };
}

// --- The Nintendo 64's paks ----------------------------------------------------------

const PAKS: { pak: Pak; name: string }[] = [
  { pak: "memory", name: "Controller Pak" },
  { pak: "rumble", name: "Rumble Pak" },
  { pak: "none", name: "Nothing" },
];

function paksSection(game: string, plug: (port: number, pak: Pak) => void) {
  const key = `texel.paks.${game}`;
  // (Only the first controller has a Controller Pak by itself, as in the core.)
  let best: Pak = "memory";
  const usual = (port: number): Pak => (best === "memory" && port > 0 ? "none" : best);
  let begun = false;
  const isPak = (p: unknown): p is Pak => PAKS.some(({ pak }) => pak === p);
  const picks = Array.from({ length: PORTS }, (_, port) => {
    const pick = h(
      "select",
      {
        "aria-label": `Player ${port + 1}'s controller`,
        onchange: () => {
          plug(port, pick.value as Pak);
          try {
            const now = picks.map((p) => p.value);
            if (now.every((p, n) => p === usual(n))) localStorage.removeItem(key);
            else localStorage.setItem(key, JSON.stringify(now));
          } catch {
            // Private mode: not remembered.
          }
        },
      },
      ...PAKS.map((p) => h("option", { value: p.pak }, p.name)),
    ) as HTMLSelectElement;
    return pick;
  });
  return {
    element: h(
      "section.accessory",
      {},
      h("h3", {}, "In the controllers"),
      h("p.muted.small", {}, "A Controller Pak keeps what some games save; a Rumble Pak shakes. A Rumble Pak can take its place once the game is saved, as on the console. In a room, they stay as the host had them."),
      ...picks.map((pick, port) => h("label.accessory-pak", {}, h("span", {}, `Player ${port + 1}`), pick)),
    ),
    /** As they were the last time the game was played. */
    begin(pak: Pak) {
      best = pak;
      begun = true;
      let kept: unknown = null;
      try {
        kept = JSON.parse(localStorage.getItem(key) ?? "null");
      } catch {
        // Private mode.
      }
      picks.forEach((pick, port) => {
        const was: unknown = Array.isArray(kept) ? kept[port] : null;
        pick.value = isPak(was) ? was : usual(port);
        if (!pick.disabled && pick.value !== usual(port)) plug(port, pick.value as Pak);
      });
    },
    /** `taken`: of the first ones, those with a Transfer Pak. */
    lock(on: boolean, taken: number) {
      picks.forEach((pick, port) => {
        pick.disabled = on || port < taken;
        pick.title = port < taken ? "This controller has a Transfer Pak." : "";
      });
      return begun;
    },
  };
}

// --- The printer ---------------------------------------------------------------

const PAPER_WIDTH = 160;
const INKS = [0xff, 0xaa, 0x55, 0x00];

function printerSection(plug: (on: boolean) => void) {
  let paper = new Uint8Array();
  let plugged = false;
  const strip = h("div.paper", { hidden: true });
  const canvas = document.createElement("canvas");
  strip.append(canvas);
  const draw = () => {
    const height = paper.length / PAPER_WIDTH;
    strip.hidden = tools.hidden = height === 0;
    if (!height) return;
    canvas.width = PAPER_WIDTH;
    canvas.height = height;
    const image = new ImageData(PAPER_WIDTH, height);
    paper.forEach((ink, k) => image.data.set([INKS[ink & 3]!, INKS[ink & 3]!, INKS[ink & 3]!, 0xff], 4 * k));
    canvas.getContext("2d")!.putImageData(image, 0, 0);
  };
  const save = () =>
    canvas.toBlob((blob) => {
      if (!blob) return;
      const url = URL.createObjectURL(blob);
      h("a", { href: url, download: "print.png" }).click();
      setTimeout(() => URL.revokeObjectURL(url), 10_000);
    });
  const tools = h(
    "div.card-actions",
    { hidden: true },
    h("button.ghost.small-button", { onclick: save }, "Download"),
    h("button.ghost.small-button", { onclick: () => ((paper = new Uint8Array()), draw()) }, "Tear off"),
  );
  const button = h(
    "button.ghost.small-button",
    {
      onclick: () => {
        plugged = !plugged;
        show();
        plug(plugged);
      },
    },
    "Plug in",
  ) as HTMLButtonElement;
  const show = () => (button.textContent = plugged ? "Unplug" : "Plug in");
  return {
    element: h(
      "section.accessory",
      {},
      h("h3", {}, "Printer"),
      h("p.muted.small", {}, "For the games that print: pictures, a Pokédex page, a diploma. The paper comes out here."),
      button,
      strip,
      tools,
    ),
    print(lines: Uint8Array) {
      const longer = new Uint8Array(paper.length + lines.length);
      longer.set(paper);
      longer.set(lines, paper.length);
      paper = longer;
      draw();
    },
    /** The cable has one end: no printer with other consoles. */
    lock(on: boolean) {
      button.disabled = on;
      if (!on || !plugged) return;
      plugged = false;
      show();
    },
  };
}

// --- The link cable --------------------------------------------------------------

function linkSection(parts: AccessoriesParts) {
  const heading = h("h3", {}, "Link cable");
  const text = h("p.muted.small");
  const error = h("p.error.small", { hidden: true, role: "alert" });
  const titles = h("datalist", { id: "link-cartridges" });
  const input = h("input", { list: "link-cartridges", placeholder: "A cartridge for it", "aria-label": "The other console's cartridge" }) as HTMLInputElement;
  let choices: Choice[] | null = null;
  const wanted = async () => {
    if (choices) return choices;
    choices = await parts.cartridges();
    titles.replaceChildren(...choices.map((c) => h("option", { value: c.title })));
    return choices;
  };
  input.addEventListener("focus", () => void wanted().catch(() => undefined), { once: true });
  const say = (why: string | null) => {
    error.textContent = why ?? "";
    error.hidden = !why;
  };
  const plug = h(
    "button.ghost.small-button",
    {
      type: "submit",
    },
    "Link",
  );
  const form = h(
    "form.accessory-add",
    {
      onsubmit: (e: Event) => {
        e.preventDefault();
        void wanted().then(
          (all) => {
            const typed = input.value.trim().toLowerCase();
            const found = all.find((c) => c.title.toLowerCase() === typed) ?? (typed ? all.find((c) => c.title.toLowerCase().includes(typed)) : all[0]);
            say(found ? null : "No such cartridge here.");
            if (found) parts.link(found.id);
          },
          (err: unknown) => say(String(err)),
        );
      },
    },
    input,
    titles,
    plug,
  );
  const bare = h(
    "p.muted.small",
    { hidden: true },
    "Or ",
    h("button.ghost.small-button", { type: "button", onclick: () => parts.link("") }, "No cartridge"),
    " for games that several can play from one cartridge: choose “Single-Pak”, or what the game calls it, and it is sent over the cable.",
  );
  let mayBeBare = false;
  const wireless = h("input", { type: "checkbox", onchange: () => parts.setWireless(wireless.checked) }) as HTMLInputElement;
  const adapters = h(
    "label.check.small",
    { hidden: true, title: "For games that ask for wireless adapters, and instead of the cable. Before the games look for each other." },
    wireless,
    " Wireless adapters instead of the cable",
  );
  const list = h("ul.linked-consoles", { hidden: true });
  return {
    element: h("section.accessory", {}, heading, text, list, form, bare, adapters, error),
    /** What is linked are Game Boy cartridges, in Transfer Paks. */
    setTransfer() {
      heading.textContent = "Transfer Pak";
      input.placeholder = "A Game Boy cartridge";
      input.setAttribute("aria-label", "The Game Boy's cartridge");
      plug.textContent = "Plug in";
    },
    setWireless(has: boolean) {
      adapters.hidden = !has;
    },
    /** What links them now; `may`: this player can choose. */
    isWireless(on: boolean, may: boolean) {
      wireless.checked = on;
      wireless.disabled = !may;
    },
    /** Whether other consoles can be without a cartridge. */
    setBare(on: boolean) {
      mayBeBare = on;
      bare.hidden = form.hidden || !on;
    },
    show(now: LinkState) {
      text.textContent = now.text;
      form.hidden = !now.more;
      bare.hidden = form.hidden || !mayBeBare;
      list.hidden = !now.consoles.length;
      list.replaceChildren(
        ...now.consoles.map((c) =>
          h(
            "li",
            {},
            h("span", {}, c.text),
            c.may ? h("button.ghost.small-button", { "aria-label": `Unplug: ${c.text}`, onclick: () => parts.unlink(c.id) }, "Unplug") : null,
          ),
        ),
      );
    },
    say,
  };
}

/** The button and its panel: what it offers follows what the cartridge and
 * its console have (`has`, once they are known). */
export function accessories(parts: AccessoriesParts) {
  const panel = h("div.accessories", { hidden: true });
  const button = h(
    "button.ghost",
    {
      hidden: true,
      onclick: () => (panel.hidden = !panel.hidden),
    },
    "Accessories",
  ) as HTMLButtonElement;
  const link = linkSection(parts);
  const printer = printerSection(parts.plugPrinter);
  const gun = gunSection(parts.game, parts.plugGun);
  const pointers = pointerSection(parts.game, parts.pointWith);
  const paks = paksSection(parts.game, parts.setPak);
  const sun = sunSection(parts.setLight);
  const cards = cardsSection(parts.showCards);
  const codes = codesSection(parts.game, parts.codes, parts.setCodes);
  return {
    panel,
    button,
    link,
    printer,
    codes,
    gun,
    pointers,
    paks,
    sun,
    cards,
    /** One of the consoles reads cards, or none any more. */
    takesCards(on: boolean) {
      if (on === cards.element.isConnected) return;
      if (on) panel.prepend(cards.element);
      else cards.element.remove();
    },
    has(senses: string[]) {
      const pak = PAKS.find((p) => senses.includes(`pak-${p.pak}`));
      if (pak) link.setTransfer();
      panel.replaceChildren(
        ...(senses.includes("camera") ? [cameraSection(parts.seen)] : []),
        ...(senses.includes("cards") ? [cards.element] : []),
        ...(senses.includes("light") ? [sun.element] : []),
        ...(senses.includes("zapper") ? [gun.element] : []),
        ...(senses.includes("pointers") ? [pointers.element] : []),
        ...(pak ? [paks.element] : []),
        ...(senses.includes(pak ? "transfer" : "link") ? [link.element] : []),
        ...(senses.includes("codes") ? [codes.element] : []),
        ...(senses.includes("printer") ? [printer.element] : []),
      );
      link.setBare(senses.includes("bare"));
      link.setWireless(senses.includes("wireless"));
      button.hidden = !panel.childElementCount;
      if (pak) paks.begin(pak.pak);
      if (senses.includes("zapper")) gun.begin();
      if (senses.includes("pointers")) pointers.begin(POINTERS.find((p) => p.pointer && senses.includes(`for-${p.pointer}`))?.pointer ?? null);
    },
  };
}
