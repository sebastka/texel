import "./style.css";
// After style.css: its themes override it.
import type { DiscKept } from "./disc-reader";
import { applyTheme, cachedTheme, modeToggle, themeOf } from "./theme";
import { renderAccount, renderLink, renderRegister, renderSignIn } from "./account";
import { accountMenu } from "./account-menu";
import { parseAdminTab, renderAdmin } from "./admin";
import { api, gameRegion, image, type Bios, type CartridgeCounts, type CartridgeConsole, type CartridgeKind, type Cartridges, type CartridgeTitle, type Console, type Details, type DiscConsole, type Firmware, type Game, type GameDetail, type GameListItem, type Platform, type SaveState, type User } from "./api";
import { BIOS_PAGES } from "./bios-pages";
import { renderSaves } from "./cards";
import { gameSave, localRomSave } from "./cartridge-save";
import { TRAITS } from "./consoles";
import { PLATFORMS, brandMenu, brandOf, isCartridgeConsole, isCartridges, isDiscConsole, isPlatform, isPlayed, platformName, type Brand } from "./platforms";
import { accessories, type Choice } from "./accessories";
import { codesPanel } from "./codes";
import type { BootRoms, CodeSet, OtherConsole, Shades } from "./protocol";
import {
  NO_INTRO_EXPLAINED,
  REDUMP_EXPLAINED,
  biosDate,
  biosDescription,
  biosGames,
  biosKind,
  biosModels,
  biosFileName,
  biosName,
  biosRelevance,
  listedBiosDescription,
  firstSentence,
  formatDate,
  formatDateTime,
  formatSize,
  parseTags,
  preferredBios,
  ps2BiosDescription,
  regionName,
  shownTitle,
  verifyExplanation,
  verifyLabel,
  verifyState,
  year,
  type VerifyState,
} from "./meta";
import { controlsView } from "./controls";
import { showBuild } from "./build";
import { h, type Child } from "./dom";
import { playersPanel } from "./gamepad-ui";
import { hasMouse, SPEEDS } from "./mouse";
import {
  type Callbacks,
  Player,
  chosenMicrophones,
  isSingStar,
  loadFlag,
  microphoneDevices,
  type MicrophoneChoice,
  saveFlag,
  smoothChosen,
} from "./player";
import type { NetStatus, Slots } from "./protocol";
import { cardSlots, parseSlots, slotsParam } from "./card-slots";
import { reportChip } from "./diagnostics";
import { LongList } from "./long-list";
import { loadPicture } from "./pictures";
import { roomBar, saveName, savedName } from "./room";
import { Room, wsUrl, type LocalIdentity, type RoomGame } from "./room-link";
import {
  addBios,
  addDiscButton,
  biosFor,
  cardsOf,
  coverImage,
  discBiosSelect,
  discCardSelects,
  forgetDisc,
  localBiosSection,
  localDiscs,
  progressLine,
  type BiosChoice,
} from "./local-page";
import { chooseFor, describe, reopen, sizeText, type DiscFiles } from "./local-disc";
import * as local from "./local-store";
import type { LocalDisc, LocalRom } from "./local-store";
import { addRoms, chipsKept, forgetRom, localRoms, romBytes } from "./local-rom";

const app = document.querySelector<HTMLDivElement>("#app")!;
// The theme last shown here, until the account says which.
applyTheme(cachedTheme());
showBuild(document.querySelector<HTMLElement>("#build")!);

const BIOS_KEY = "texel.bios";

/** PlayStation BIOSes: the ones games can be played with. */
let biosList: Bios[] = [];
let ps2BiosList: Bios[] = [];
/** The BIOSes of the other consoles: listed only, but for the Game Boys' (see
 * `bootRoms`). */
let listedBios: Bios[] = [];
/** Firmware other than BIOSes: the PS2's (DVD player, arcade, MechaCon), the GameCube's disc drive's. */
let firmwareList: Firmware[] = [];
let games: GameListItem[] = [];
/** How many cartridge games there are, and the lists asked for so far:
 * thousands of titles, fetched as their console is shown. */
let cartridgeCounts: CartridgeCounts[] = [];
const cartridgeLists = new Map<Cartridges, { version: string; titles: CartridgeTitle[] }>();
/** The signed-in user: null shows the sign-in page (but to join a room). */
let me: User | null = null;
let player: Player | null = null;
/** The game the player runs (the PlayStation's: the one a room can play). */
let playing: RoomGame | null = null;

// --- Room (netplay) ---------------------------------------------------------------
// A room lasts across pages (see room-link.ts): its bar is under the header
// on every page. The host's games are the room's; the others follow them
// (`#/room`).

let room: Room | null = null;
/** Why the last room ended, until dismissed. */
let roomEnded: string | null = null;
/** The room's game as the player runs it, and the epoch it joined. */
let roomNet: NetStatus | null = null;
let playerEpoch: number | null = null;
/** Titles of the rooms' games, for guests without the library. */
const titles = new Map<string, string>();
/** The player's cartridge page, told of the consoles linked in the room. */
let onRoomLink: (() => void) | null = null;
/** The cartridge played takes four controllers. */
let fourPads = false;
/** The player page's locks, to update with the room. */
let onRoomChange: (() => void) | null = null;

const bar = roomBar({
  setPorts: (ports) => {
    room?.setPorts(ports);
    player?.setNetPorts(ports);
  },
  setView: (view) => {
    room?.setView(view);
    player?.setNetView(view);
  },
  setSettings: (settings) => room?.setSettings(settings),
  say: (text) => room?.say(text),
  leave: () => {
    const guest = !room?.isHost;
    room?.leave();
    // A guest leaves the game too; a host plays on, alone.
    if (guest && location.hash === "#/room") location.hash = me ? gamesHash() : "#/join";
  },
  dismiss: () => {
    roomEnded = null;
    renderBar();
  },
});

function renderBar() {
  if (room) {
    const title = room.game
      ? (room.game.local?.title ?? games.find((g) => g.id === room!.game!.game)?.title ?? titles.get(room.game.game) ?? null)
      : null;
    const here = playerEpoch !== null && playerEpoch === room.epoch;
    bar.render({ room, net: here ? roomNet : null, title: title && shownTitle(title), here, four: here && fourPads });
  } else bar.render(roomEnded ? { ended: roomEnded } : null);
  for (const b of document.querySelectorAll<HTMLElement>(".open-room")) b.hidden = !!room;
  onRoomChange?.();
}

/** The player runs the room's game: the room's messages go to it. */
function attach(r: Room) {
  playerEpoch = r.epoch;
  roomNet = null;
  const p = player;
  r.relay = (data) => p?.netIn(data);
}

function stopPlayer() {
  // Out of the room's game: the host stops it for everyone, the others
  // stop holding it up.
  if (player && room && playerEpoch === room.epoch && room.state === "open") {
    if (room.isHost) {
      if (room.game) room.load(null);
    } else room.idle();
  }
  if (room) room.relay = null;
  player?.stop();
  player = null;
  playing = null;
  playerEpoch = null;
  roomNet = null;
  onRoomChange = null;
  onRoomLink = null;
  bar.dock(null);
  if (room) renderBar();
}

/** Shows `hash`, even when it is shown already. */
function go(hash: string) {
  if (location.hash === hash) route();
  else location.hash = hash;
}

/** Opens a room (host) or joins one. */
function enterRoom(url: string) {
  room?.leave();
  roomEnded = null;
  const r = new Room(url, {
    change: renderBar,
    chat: (line) => {
      if (room === r) bar.chat(line);
    },
    welcome: () => {
      if (r.isHost) {
        // Opened while playing: that game is the room's (as it is).
        if (playing) r.load(playing);
      } else go("#/room");
    },
    game: (g) => {
      if (g && !titles.has(g.game) && !games.some((x) => x.id === g.game)) {
        void api.game(g.game).then((d) => {
          titles.set(g.game, d.title);
          renderBar();
        }, () => undefined);
      }
      if (r.isHost) {
        // The host's running game: the room's from now.
        if (g && player && playing?.game === g.game && playing.bios === g.bios) {
          attach(r);
          player.attachNetplay(r.snapshot());
        }
      } else if (g) go("#/room");
      else if (location.hash === "#/room") route();
    },
    link: () => {
      if (playerEpoch !== null) onRoomLink?.();
    },
    settings: (previous, restarted) => {
      // Rollback changed in the game: its session starts again on this
      // machine (the host plays on, the others take its state).
      if (restarted && player && playerEpoch === previous) {
        playerEpoch = r.epoch;
        roomNet = null;
        player.attachNetplay(r.snapshot());
      }
      renderBar();
    },
    host: () => {
      const running = roomNet?.state === "playing" || roomNet?.state === "stalled";
      // In the game: it goes on (with this member as its host, maybe).
      if (playerEpoch !== null && running) playerEpoch = r.epoch;
      // A new host out of the game: it stops, for everyone to choose again.
      else if (r.isHost && r.game) r.load(null);
      if (r.isHost && location.hash === "#/room" && !running) route();
    },
    end: (why) => {
      if (room !== r) return;
      // The next room starts with its own chat.
      bar.clearChat();
      if (player && playerEpoch !== null) player.leaveNetplay();
      room = null;
      roomNet = null;
      playerEpoch = null;
      roomEnded = why || null;
      renderBar();
      if (location.hash === "#/room") route();
    },
  });
  room = r;
  renderBar();
}

async function openRoom() {
  // Whether the server would open one (a WebSocket refused tells nothing).
  const check = await fetch("/api/netplay/host/check", { credentials: "same-origin" }).catch(() => null);
  if (check && !check.ok) {
    roomEnded = (await check.text().catch(() => "")) || "The room could not be opened.";
    if (location.hash === "#/room") route();
    else location.hash = "#/room";
    return;
  }
  if (me) return enterRoom(wsUrl("/api/netplay/host"));
  // A visitor: under the name they give (kept for next time).
  const name = (savedName() || prompt("Your name in the room:") || "").trim();
  if (!name) return;
  saveName(name);
  enterRoom(wsUrl(`/api/netplay/host?name=${encodeURIComponent(name)}`));
}

/** The room's page: its game, or what it waits for. */
function renderRoom() {
  if (room?.game && room.state === "open") {
    const { game, bios } = room.game;
    // A disc each member supplies: this one's copy.
    if (room.game.local && isCartridgeConsole(room.game.local.console)) {
      if (room.isHost) location.hash = `#/play/local-${game}/${room.game.local.console}`;
      else void renderRoomRom(room.game.local);
      return;
    }
    if (room.game.local) {
      if (room.isHost) location.hash = `#/games/${room.game.local.console}`;
      else renderRoomLocal({ ...room.game, local: room.game.local });
      return;
    }
    // A cartridge (a Game Boy Advance may have a BIOS): its console from its
    // details.
    if (!bios || bios === ADVANCE_BIOS) {
      stopPlayer();
      void api.game(game).then(
        (d) => {
          if (location.hash !== "#/room" || room?.game?.game !== game || !isCartridgeConsole(d.console)) return;
          if (room.isHost) location.hash = `#/play/${game}/${d.console}`;
          else renderCartridge(game, d.console, true);
        },
        () => undefined,
      );
      return;
    }
    // The host's own game is at its own address.
    if (room.isHost) location.hash = `#/play/${game}/${bios}`;
    else if (games.some((g) => g.id === game)) renderPlayer(game, bios, true);
    else {
      // A guest without the library: the game's console from its details.
      stopPlayer();
      void api.game(game).then(
        (d) => {
          if (location.hash !== "#/room" || room?.game?.game !== game) return;
          if (d.console === "ps2") renderConsole(bios, d, null, true);
          else renderPlayer(game, bios, true);
        },
        () => renderPlayer(game, bios, true),
      );
    }
    return;
  }
  stopPlayer();
  const text = !room
    ? (roomEnded ?? "You are in no room.")
    : room.state === "connecting"
      ? "Joining the room…"
      : room.isHost
        ? "Start a game from the library: everyone in the room plays it with you."
        : `${room.hostName} is choosing a game: it starts here for everyone.`;
  app.replaceChildren(
    header(null),
    h(
      "main.join",
      {},
      h("h1", {}, "Play together"),
      h("p.muted", {}, text),
      !room
        ? h("a.button.ghost", { href: "#/join" }, "Join a room")
        : room.isHost
          ? h("a.button.primary", { href: gamesHash() }, "Choose a game")
          : null,
    ),
  );
}

function external(href: string, text: string) {
  return h("a.external", { href, target: "_blank", rel: "noopener noreferrer" }, text);
}

/** The console last shown among those emulated, for their saves. */
let shownConsole: Console = "ps1";
/** The console tab last shown, for the header's links; and in each brand. */
let shownPlatform: Platform = "ps1";
const lastOf: Record<Brand, Platform> = { sony: "ps1", nintendo: "nes", sega: "megadrive" };
const PLATFORM_KEY = "texel.platform";

function show(p: Platform) {
  shownPlatform = p;
  lastOf[brandOf(p)] = p;
  if (isPlayed(p)) shownConsole = p;
  try {
    localStorage.setItem(PLATFORM_KEY, p);
  } catch {
    // Private mode: not remembered.
  }
}

try {
  const last = localStorage.getItem(PLATFORM_KEY) ?? undefined;
  if (isPlatform(last)) show(last);
} catch {
  // Private mode.
}

/** The Games page's tabs: a console's games, or the PlayStation's by
 * hobbyists (Net Yaroze), apart: small ones, by the hundred. */
type Section = Platform | "yaroze";
/** Net Yaroze games are what the Games page shows. */
let yarozeShown = false;
/** Which of a console's cartridge games the Games page shows. */
let kindShown: CartridgeKind = "release";
const KINDS: { kind: CartridgeKind; name: string; title: string }[] = [
  { kind: "release", name: "Releases", title: "Games that were sold, licensed or not" },
  { kind: "prototype", name: "Prototypes and demos", title: "Prototypes, betas, demos and samples" },
  { kind: "homebrew", name: "Homebrew and pirates", title: "Made after the console's time, or pirated" },
];
const kindHash = (p: Platform, k: CartridgeKind) => `#/games/${p}${k === "release" ? "" : `/${k}`}`;
const gamesHash = () => (yarozeShown ? "#/games/yaroze" : isCartridges(shownPlatform) ? kindHash(shownPlatform, kindShown) : `#/games/${shownPlatform}`);

const parseConsole = (s: string | undefined): Console => (isPlatform(s) && isPlayed(s) ? s : shownConsole);
/** Visitors have their own games only. */
const parsePlatform = (s: string | undefined): Platform => {
  const p = isPlatform(s) ? s : shownPlatform;
  return me ? p : isPlayed(p) ? p : shownConsole;
};

export type Page = "games" | "bios" | "saves" | "join" | "admin" | "account";

/** The header, and the room's bar under it. */
function header(active: Page | null, ...right: Node[]): DocumentFragment {
  const tab = (name: Page, href: string, label: string) => h(`a.tab${active === name ? ".active" : ""}`, { href }, label);
  const games = tab("games", gamesHash(), "Games");
  const bios = tab("bios", `#/bios/${shownPlatform}`, "BIOS");
  // The library's brands, on every page of the library's users.
  const brands =
    (me || visitorsAllowed) && active
      ? brandMenu(brandOf(shownPlatform), (p) => !!me || isPlayed(p), (b) => {
          if (b !== brandOf(shownPlatform)) yarozeShown = false;
          const last = me || isPlayed(lastOf[b]) ? lastOf[b] : PLATFORMS.find((p) => p.brand === b && isPlayed(p.id))!.id;
          const to =
            active === "saves"
              ? `#/saves/${isPlayed(last) ? last : (PLATFORMS.find((p) => p.brand === b && isPlayed(p.id))?.id ?? shownConsole)}`
              : `#/${active === "bios" ? "bios" : "games"}/${yarozeShown ? "yaroze" : last}`;
          location.hash = to;
        })
      : null;
  const join = tab("join", "#/join", "Join");
  // Visitors: their discs, BIOS files and cards, on the same pages (users
  // reach their cards from the account menu).
  const tabs = me
    ? [games, bios, join]
    : visitorsAllowed
      ? [games, bios, tab("saves", `#/saves/${parseConsole(undefined)}`, "Saves"), join]
      : [join];
  const account = me
    ? accountMenu(me, () => void signOut())
    : h("a.button.ghost.small-button", { href: "#/signin" }, "Sign in");
  // Rooms are opened by members with an account, and visitors when they
  // are allowed (rooms of their own discs).
  const together = me || visitorsAllowed
    ? h(
        "button.ghost.open-room",
        {
          hidden: !!room,
          title: "Open a room: friends join it with its code, and play the games you start with you, in their browser.",
          onclick: () => void openRoom(),
        },
        "Play together",
      )
    : null;
  // The page's tools and the avatar stay together, on the right: when the
  // header runs out of room, they go to the next line as one.
  const fragment = document.createDocumentFragment();
  fragment.append(
    h(
      "header",
      {},
      h(
        "div.header-main",
        {},
        h("a.brand", { href: me || visitorsAllowed ? gamesHash() : "#/signin" }, h("span.logo", {}, ""), h("span.brand-name", {}, "Texel")),
        brands,
        h("nav", { "aria-label": "Sections" }, ...tabs),
      ),
      h("div.header-tools", {}, ...right, ...(together ? [together] : []), modeToggle(), account),
    ),
    bar.element,
  );
  return fragment;
}

async function signOut() {
  stopPlayer();
  room?.leave();
  try {
    const { redirect } = await api.logout();
    me = null;
    if (redirect) location.href = redirect;
    else location.hash = "#/signin";
  } catch (e) {
    alert(`Signing out failed: ${String(e)}`);
  }
}

/** What the account, card and admin pages need from here. */
export interface Shell {
  app: HTMLElement;
  header: (active: Page | null, ...right: Node[]) => Node;
  me: () => User | null;
  /** After signing in or out: reloads the lists and shows `hash`. */
  signedIn: (user: User | null, hash?: string) => void;
  /** The user changed (their own settings): nothing to reload. */
  updated: (user: User) => void;
  games: () => GameListItem[];
  stopPlayer: () => void;
  /** One tab per console, under a page's title. */
  /** `suffix`: after the console in the tabs' links (another user's cards: `/<id>`). */
  consoleTabs: (page: "saves", active: Console, count: (c: Console) => number, suffix?: string) => HTMLElement;
}

const shell: Shell = {
  app,
  header,
  me: () => me,
  signedIn: (user, hash = gamesHash()) => {
    me = user;
    // Out of the registration page's own address.
    if (location.pathname !== "/" || location.search) history.replaceState(null, "", `/${hash}`);
    void load().then(() => {
      if (location.hash === hash) route();
      else location.hash = hash;
    });
  },
  updated: (user) => {
    me = user;
    applyTheme(themeOf(user));
  },
  games: () => games,
  stopPlayer,
  consoleTabs: (page, active, count, suffix) => consoleTabs(page, active, (p) => (isPlayed(p) ? count(p) : null), suffix),
};

/** One tab per console of the same brand, under a page's title:
 * `#/games/ps2`, `#/bios/ps1`... Where only consoles that play have
 * something (saves, a visitor's own games): those. */
function consoleTabs(page: "games" | "bios" | "saves", active: Platform, count: ((p: Platform) => number | null) | null, suffix = "") {
  const shown = PLATFORMS.filter((p) => p.brand === brandOf(active) && (me && page !== "saves" ? true : page === "bios" ? isDiscConsole(p.id) : isPlayed(p.id)));
  const counts = shown.map((p) => count?.(p.id));
  // So wide are they, in their letters' size: a small window makes these
  // smaller, for one line (`.subtabs`).
  const ems = shown.reduce((sum, p, i) => sum + p.name.length * 0.52 + 2.05 + (typeof counts[i] === "number" ? 1.9 + String(counts[i]).length * 0.5 : 0), 0);
  const nav = h(
    "nav.subtabs",
    { "aria-label": "Console", style: `--ems: ${ems.toFixed(1)}; --tabs: ${shown.length}` },
    ...shown.map(({ id, name }) =>
      h(
        `a.subtab${id === active ? ".active" : ""}`,
        id === active ? { href: `#/${page}/${id}${suffix}`, "aria-current": "page" } : { href: `#/${page}/${id}${suffix}` },
        name,
        typeof count?.(id) === "number" ? h("span.subtab-count", {}, String(count(id))) : null,
      ),
    ),
  );
  return h("div.subtabs-box", {}, nav);
}

/** A multi-disc game's discs, in the list: how many, or which are here
 * when some are missing ("Disc 2 of 2"). */
function discsTag(g: Game) {
  const total = g.discs.length + g.missingDiscs.length;
  if (!g.missingDiscs.length) return h("span.tag", {}, `${total} discs`);
  const here = g.discs.map((d) => d.number).join(", ");
  const missing = g.missingDiscs.map((n) => `Disc ${n}`).join(", ");
  return h("span.tag", { title: `${missing}: not in the library` }, `Disc${g.discs.length > 1 ? "s" : ""} ${here} of ${total}`);
}

/** Games of a console, one entry per multi-disc game. */
const gamesOf = (s: Section) =>
  games.filter((g) => (s === "yaroze" ? g.netYaroze : g.console === s && !g.netYaroze) && (!g.discs.length || g.discs[0]?.id === g.id));

/** The Games page's tabs: the consoles and, under the PlayStation where the
 * library has Net Yaroze games, those that were sold and these. */
function gamesTabs(active: Section): Node[] {
  const yaroze = gamesOf("yaroze").length;
  const count = (c: Platform) =>
    isCartridges(c) ? (cartridgeCounts.find((x) => x.console === c)?.release ?? 0) : gamesOf(c).length + (c === "ps1" ? yaroze : 0);
  const tabs: Node[] = [consoleTabs("games", active === "yaroze" ? "ps1" : active, me ? count : null)];
  if (yaroze && (active === "ps1" || active === "yaroze")) {
    const tab = (section: Section, name: string, title: string) =>
      h(
        `a.release-tab${section === active ? ".active" : ""}`,
        { href: `#/games/${section}`, title, ...(section === active ? { "aria-current": "page" } : {}) },
        name,
        h("span.subtab-count", {}, String(gamesOf(section).length)),
      );
    tabs.push(
      h(
        "nav.release-tabs",
        { "aria-label": "PlayStation games" },
        tab("ps1", "Official releases", "Games that were sold"),
        tab("yaroze", "Net Yaroze", "Games made by hobbyists with Sony's Net Yaroze kit"),
      ),
    );
  }
  const counts = cartridgeCounts.find((c) => c.console === active);
  if (counts && (counts.prototype || counts.homebrew)) {
    tabs.push(
      h(
        "nav.release-tabs",
        { "aria-label": `${platformName(counts.console)} games` },
        ...KINDS.map(({ kind, name, title }) =>
          h(
            `a.release-tab${kind === kindShown ? ".active" : ""}`,
            { href: kindHash(counts.console, kind), title, ...(kind === kindShown ? { "aria-current": "page" } : {}) },
            name,
            h("span.subtab-count", {}, String(counts[kind])),
          ),
        ),
      ),
    );
  }
  return tabs;
}

const VERIFY_CLASS: Record<VerifyState, string> = {
  verified: "good",
  mismatch: "warn",
  unidentified: "warn",
  pending: "muted",
  unreadable: "bad",
  converted: "muted",
};

function verifyBadge(g: Game) {
  const state = verifyState(g);
  const title = isCartridges(g.console)
    ? state === "verified"
      ? "Its checksum is in No-Intro's list: a complete, unmodified dump of the cartridge."
      : "No-Intro's list, as libretro publishes it, has no ROM with this checksum."
    : state === "verified"
      ? "Bit-for-bit identical to the Redump dump: a complete, unmodified image of the original disc."
      : state === "mismatch"
        ? "Checksums differ from Redump: damaged, modified, or another dump layout."
        : state === "unidentified"
          ? "No Redump entry matches this disc."
          : state === "pending"
            ? "Checksums are being computed in the background."
            : state === "converted"
              ? "Converted from the original image: its checksums cannot be compared with Redump's."
              : (g.error ?? "");
  return h(`span.badge.${VERIFY_CLASS[state]}`, { title }, verifyLabel(g));
}

function biosBadge(b: Bios) {
  if (b.variant === "OpenBIOS") {
    return h("span.badge.muted", { title: "Built from source by the PCSX-Redux project: no list of checksums exists for it" }, "Open source");
  }
  if (b.variant === "OpenPS2BIOS") {
    return h("span.badge.muted", { title: "Built from source by the OpenPS2BIOS project: no list of checksums exists for it" }, "Open source");
  }
  if (b.verified === true) {
    const by =
      b.verifiedBy === "libretro"
        ? "Matches a known-good dump listed by libretro (Redump does not cover it)"
        : b.verifiedBy === "MAME"
          ? "Matches a known-good dump listed by MAME (Redump does not cover it)"
          : b.verifiedBy === "No-Intro"
            ? "Its checksum is in No-Intro's list"
          : "Matches a dump in Redump's BIOS DAT";
    return h("span.badge.good", { title: by }, "Verified");
  }
  if (b.verified === false) return h("span.badge.warn", { title: "In no list of known-good dumps: modified or bad dump" }, "Unknown dump");
  const why = isCartridges(b.console) ? "The copy of No-Intro's list Texel downloads has no BIOSes" : "Redump's BIOS DAT is not downloaded yet";
  return h("span.badge.muted", { title: why }, "Unchecked");
}

const FIRMWARE_KINDS: Record<Firmware["kind"], { title: string; name: string; note: string }> = {
  dvd: {
    title: "DVD player",
    name: "DVD Player",
    note: "The console's DVD video player (its rom1). Listed only: Texel does not play DVD video.",
  },
  arcade: {
    title: "Arcade boards",
    name: "Arcade BIOS",
    note: "The BIOS of a PS2-based arcade board. Listed only: arcade games are not emulated.",
  },
  mechacon: {
    title: "MechaCon",
    name: "MechaCon",
    note: "The firmware of the disc drive's controller in slim consoles. Listed only: Texel answers the drive's commands itself.",
  },
  "gamecube-drive": {
    title: "Disc drive",
    name: "Disc drive",
    note: "The firmware of the console's disc drive, which reads and checks the discs. Listed only: Texel does not play GameCube games yet.",
  },
};

function firmwareBadge(f: Firmware) {
  if (f.verified === true) return h("span.badge.good", { title: "Matches a dump in Redump's BIOS DAT" }, "Verified");
  if (f.verified === null) return h("span.badge.muted", { title: "Redump's BIOS DAT is not downloaded yet" }, "Unchecked");
  return h("span.badge.warn", { title: "Not in Redump's BIOS DAT: modified or bad dump" }, "Unknown dump");
}

/** A console's table of firmware other than BIOSes, by kind. */
function firmwareTable(list: Firmware[]) {
  const kinds = ["dvd", "arcade", "mechacon", "gamecube-drive"] as const;
  const sorted = [...list].sort(
    (a, b) => kinds.indexOf(a.kind) - kinds.indexOf(b.kind) || (a.date ?? "").localeCompare(b.date ?? "") || a.file.localeCompare(b.file),
  );
  const rows = sorted.flatMap((f, i) => {
    const kind = FIRMWARE_KINDS[f.kind];
    const heading = i === 0 || sorted[i - 1]!.kind !== f.kind ? [h("tr.group-row", {}, h("th", { colSpan: 5 }, kind.title))] : [];
    return [
      ...heading,
      h(
        "tr",
        {},
        h("td.bios-cell", {}, h("div.bios-name", {}, f.model ?? `${kind.name} ${f.version}`), h("div.muted.small", {}, f.file)),
        h("td.nowrap.fact-cell", { "data-label": "Version" }, f.version),
        h("td.nowrap.fact-cell", { "data-label": "Date" }, formatDate(f.date) ?? "—"),
        h("td.nowrap.fact-cell", {}, firmwareBadge(f)),
        h(
          "td.relevance.desc-cell",
          {},
          h("div.small", {}, kind.note),
          h("div.sha", { title: `SHA-1 ${f.sha1} (click to copy)`, onclick: () => void navigator.clipboard?.writeText(f.sha1) }, `SHA-1 ${f.sha1.slice(0, 12)}…`),
        ),
      ),
    ];
  });
  return h(
    "section",
    {},
    h("div.page-head", {}, h("h2", {}, "Other firmware"), h("span.count", {}, `${list.length} image${list.length === 1 ? "" : "s"}`)),
    h(
      "table.bios-list",
      {},
      h("thead", {}, h("tr", {}, h("th", {}, "Firmware"), h("th", {}, "Version"), h("th", {}, "Date"), h("th", {}, "Dump"), h("th", {}, "Notes"))),
      h("tbody", {}, ...rows),
    ),
  );
}

function cover(g: Game, kind: "boxart" | "title" | "snap" = "boxart", cls = "cover", small = false) {
  const fallback = h("div.cover-fallback", {}, kind === "boxart" ? shownTitle(g.title) : "");
  // A disc from this computer: its serial's, from the catalog.
  if (isLocal(g) && !g.known) return fallback;
  const src = isLocal(g) ? api.catalogImage(g.console, g.known!, kind, small) : image(g.id, kind, small);
  const img = h(`img.${cls}`, { alt: "", decoding: "async" }) as HTMLImageElement;
  loadPicture(img, src, () => img.replaceWith(fallback));
  return img;
}

// --- BIOS choice ------------------------------------------------------------------

function rememberedBios(): string | null {
  try {
    return localStorage.getItem(BIOS_KEY);
  } catch {
    return null;
  }
}

function rememberBios(id: string) {
  try {
    localStorage.setItem(BIOS_KEY, id);
  } catch {
    // Private mode: not remembered.
  }
}

/** The BIOS images of a game's console. */
function biosesFor(game?: Game): Bios[] {
  return game?.console === "ps2" ? ps2BiosList : biosList;
}

/** The remembered BIOS when it suits the game, else the preferred one of its region. */
function defaultBios(game?: Game): Bios | undefined {
  const list = biosesFor(game);
  const remembered = list.find((b) => b.id === rememberedBios());
  const region = game ? gameRegion(game) : null;
  if (remembered && (!region || remembered.region === region || remembered.region === "any")) return remembered;
  const preferred = preferredBios(list);
  return (region ? preferred.get(region) : undefined) ?? preferred.get("any") ?? remembered ?? list[0];
}

// --- Games list ---------------------------------------------------------------------

/** A game from this computer, listed with the library's. */
interface LocalItem extends GameListItem {
  console: Console;
  local: LocalDisc | LocalRom;
  /** What the catalog finds its pictures by. */
  known: string | null;
}
const isLocal = (g: Game): g is LocalItem => "local" in g;

type CatalogDetails = Awaited<ReturnType<typeof api.catalogDetails>>;
/** What the catalog says of a serial (name, tags, details), once a page load. */
const catalogCache = new Map<string, Promise<CatalogDetails | null>>();
function catalogOf(c: Console, serial: string): Promise<CatalogDetails | null> {
  const key = `${c}/${serial}`;
  let found = catalogCache.get(key);
  if (!found) {
    found = api.catalogDetails(c, serial).catch(() => null);
    catalogCache.set(key, found);
    // Not all there yet: asked again next time.
    void found.then((entry) => entry?.detailsPending && catalogCache.delete(key));
  }
  return found;
}

function localItem(d: LocalDisc, entry: CatalogDetails | null): LocalItem {
  return {
    id: `local-${d.hash}`,
    console: d.console,
    path: d.archive?.file ?? d.names[0] ?? "",
    serial: d.serial,
    name: entry?.name ?? null,
    title: d.title,
    tags: entry?.tags ?? [],
    verified: null,
    error: null,
    disc: null,
    discs: [],
    missingDiscs: [],
    netYaroze: false,
    author: null,
    converted: false,
    details: entry?.details ?? null,
    size: d.size,
    local: d,
    known: d.serial,
  };
}

function localRomItem(r: LocalRom, entry: CatalogDetails | null): LocalItem {
  return {
    id: `local-${r.hash}`,
    console: r.console,
    path: r.file,
    serial: null,
    name: entry?.name ?? null,
    title: r.title,
    tags: entry?.tags ?? [],
    verified: null,
    error: null,
    disc: null,
    discs: [],
    missingDiscs: [],
    netYaroze: false,
    author: null,
    converted: false,
    details: entry?.details ?? null,
    size: r.size,
    local: r,
    known: r.known ? r.hash : null,
  };
}

/** Where a user's saves of a disc from their computer are kept: by its
 * serial (shared with the library's copies), else by its hash (see the
 * server's `local_save_key`). */
function localSaveId(d: LocalDisc): string {
  return d.serial && /^[A-Za-z0-9-]{1,64}$/.test(d.serial) ? `serial-${d.serial}` : `disc-${d.hash.slice(0, 40)}`;
}

/** A BIOS choice as the server keeps it with states and games. */
function serverBios(choice: BiosChoice): string {
  return choice.startsWith("server:") ? choice.slice(7) : `local:${choice.slice(6, 62)}`;
}

const localBadge = (c: Platform) =>
  h(
    "span.badge.accent",
    {
      title: isCartridgeConsole(c)
        ? "A game from this computer, kept in this browser: it is never sent to the server."
        : "A disc image on this computer: the browser reads it as the game runs, it is never sent to the server.",
    },
    "On this computer",
  );

type SortKey = "title" | "year" | "genre" | "developer" | "region" | "verified";
let sortKey: SortKey = "title";
let sortAsc = true;
let searchText = "";

function sortValue(g: GameListItem, key: SortKey): string {
  const d = g.details;
  switch (key) {
    case "title":
      return g.title.toLowerCase();
    case "year":
      return d?.releaseDate ?? "9999";
    case "genre":
      return (d?.genres[0] ?? "~").toLowerCase();
    case "developer":
      return (d?.developers[0] ?? "~").toLowerCase();
    case "region":
      return regionsOf(g).join() || "~";
    case "verified":
      return isLocal(g) ? "~local" : verifyState(g);
  }
}

/** Its regions: for a cartridge's title, all of its versions'. */
const regionsOf = (g: GameListItem): string[] => ("regions" in g ? (g as CartridgeTitle).regions : parseTags(g.tags).regions);

/** What the search looks in. */
function searchable(g: GameListItem): string {
  const d = g.details;
  return [g.title, shownTitle(g.title), g.serial ?? "", ...g.tags, ...regionsOf(g), ...(d?.genres ?? []), ...(d?.developers ?? []), ...(d?.publishers ?? []), year(d?.releaseDate)].join("\n").toLowerCase();
}

/** Compares titles, names...: quicker than `localeCompare` by the thousand. */
const byName = new Intl.Collator().compare;

// Filters, under the console tabs: a value per field, per console.
type FilterKey = "year" | "genre" | "developer" | "publisher" | "region" | "dump";
const FILTERS: { key: FilterKey; label: string }[] = [
  { key: "year", label: "Released" },
  { key: "genre", label: "Genre" },
  { key: "developer", label: "Developer" },
  { key: "publisher", label: "Publisher" },
  { key: "region", label: "Region" },
  { key: "dump", label: "Dump" },
];
/** What a game lacks a value for, as a filter value. */
const UNKNOWN = "";
const filters = Object.fromEntries(PLATFORMS.map((p) => [p.id, {}])) as Record<Platform, Partial<Record<FilterKey, string>>>;

/** A game's values for a filter (none: unknown). */
function filterValues(g: GameListItem, key: FilterKey): string[] {
  const d = g.details;
  switch (key) {
    case "year":
      return year(d?.releaseDate) ? [year(d?.releaseDate)] : [];
    case "genre":
      return d?.genres ?? [];
    case "developer":
      return d?.developers ?? [];
    case "publisher":
      return d?.publishers ?? [];
    case "region":
      return regionsOf(g);
    case "dump":
      return [isLocal(g) ? "On this computer" : verifyLabel(g)];
  }
}

function renderGames(platform: Platform = parsePlatform(undefined), kind: CartridgeKind = "release") {
  stopPlayer();
  show(platform);
  yarozeShown = false;
  kindShown = kind;
  if (me && isCartridges(platform)) {
    const version = cartridgeCounts.find((c) => c.console === platform)?.version ?? "";
    if (cartridgeLists.get(platform)?.version !== version) {
      const here = location.hash;
      const loading = h("p.empty", {}, "Loading…");
      app.replaceChildren(header("games"), h("main.page", {}, h("div.page-head", {}, h("h1", {}, "Games")), ...gamesTabs(platform), loading));
      api.cartridges(platform).then(
        (titles) => {
          cartridgeLists.set(platform, { version, titles });
          if (location.hash === here && document.body.contains(loading)) renderGames(platform, kind);
        },
        (e: unknown) => (loading.textContent = `The list could not be read: ${String(e)}`),
      );
      return;
    }
  }
  const listed = isCartridges(platform) ? (cartridgeLists.get(platform)?.titles ?? []).filter((t) => t.kind === kind) : gamesOf(platform);
  const count = h("span.count");
  const active = filters[platform];
  const filterBar = h("div.filters", { role: "group", "aria-label": "Filters" });
  // Discs from this computer, with the library's games.
  let locals: LocalItem[] = [];
  // All of them, in order, with what each is searched and filtered by:
  // worked out once, not at each letter typed.
  type Entry = { game: GameListItem; text: string; values: Record<FilterKey, string[]> };
  let all: Entry[] = [];
  const order = () => {
    all = [...locals, ...listed]
      .map((game) => ({ game, key: sortValue(game, sortKey) }))
      .sort((a, b) => {
        const c = byName(a.key, b.key);
        return (sortAsc ? c : -c) || byName(a.game.title, b.game.title);
      })
      .map(({ game }) => ({
        game,
        text: searchable(game),
        values: Object.fromEntries(FILTERS.map(({ key }) => [key, filterValues(game, key)])) as Record<FilterKey, string[]>,
      }));
  };
  const passes = ({ values }: Entry, except?: FilterKey) =>
    FILTERS.every(({ key }) => {
      const want = active[key];
      if (want === undefined || key === except) return true;
      return want === UNKNOWN ? !values[key].length : values[key].includes(want);
    });
  const addError = h("p.error", { hidden: true, role: "alert" });
  const addFailed = (e: unknown) => {
    addError.textContent = e instanceof Error ? e.message : String(e);
    addError.hidden = false;
  };
  const addNote = h("p.muted", { hidden: true, role: "status" });
  const add = !(me || visitorsAllowed)
    ? null
    : isDiscConsole(platform)
      ? addDiscButton({ play: (disc, files) => playLocal(disc, files) }, addFailed)
      : isCartridgeConsole(platform)
        ? h(
            "span.local-choose",
            {},
            h(
              "button.ghost",
              {
                title: `The games' files, or zips of them${platform === "snes" ? ", and the programs of their chips" : ""}. They stay on your computer, kept in this browser.`,
                onclick: () => {
                  addError.hidden = addNote.hidden = true;
                  const noted = (chips: string[]) => {
                    addNote.textContent = `Kept for the games that need it: ${chips.join(", ")}.`;
                    addNote.hidden = false;
                  };
                  void addRoms(noted).then((roms) => {
                    const last = roms.at(-1);
                    if (!last) return;
                    // One game: its page; several: the list they are in.
                    const to = roms.length === 1 ? `#/game/local-${last.hash}` : `#/games/${last.console}`;
                    if (location.hash === to) renderGames(platform, kind);
                    else location.hash = to;
                  }, addFailed);
                },
              },
              "Add games from this computer…",
            ),
          )
        : null;
  // The filters' choices: the values of the games the search and the other
  // filters let through, with how many games have each.
  const fillFilters = (searched: Entry[]) => {
    const selects = FILTERS.map(({ key, label }) => {
      const counts = new Map<string, number>();
      for (const g of searched) {
        if (!passes(g, key)) continue;
        const values = g.values[key];
        for (const v of values.length ? new Set(values) : [UNKNOWN]) counts.set(v, (counts.get(v) ?? 0) + 1);
      }
      const values = [...counts.keys()].filter((v) => v !== UNKNOWN);
      values.sort(key === "year" ? (a, b) => byName(b, a) : byName);
      if (counts.has(UNKNOWN)) values.push(UNKNOWN);
      const chosen = active[key];
      // A choice no game has any more stays listed, with none.
      if (chosen !== undefined && !counts.has(chosen)) values.push(chosen);
      const select = h(
        "select.filter",
        {
          "aria-label": label,
          class: chosen !== undefined ? "filter active" : "filter",
          onchange: (e: Event) => {
            const v = (e.target as HTMLSelectElement).value;
            if (v === "*") delete active[key];
            else active[key] = v.slice(1);
            fill();
          },
        },
        h("option", { value: "*", selected: chosen === undefined }, `${label}: any`),
        ...values.map((v) =>
          h(
            "option",
            { value: `=${v}`, selected: v === chosen },
            `${v === UNKNOWN ? "Unknown" : v} (${counts.get(v) ?? 0})`,
          ),
        ),
      );
      return select;
    });
    const any = Object.keys(active).length > 0;
    const clear = h(
      "button.ghost.small",
      {
        hidden: !any,
        onclick: () => {
          for (const { key } of FILTERS) delete active[key];
          fill();
        },
      },
      "Clear filters",
    );
    filterBar.replaceChildren(...selects, clear);
  };
  let filtersLater = 0;
  const fill = (typing = false) => {
    const needle = searchText.trim().toLowerCase();
    const searched = needle ? all.filter((g) => g.text.includes(needle)) : all;
    // (Hundreds of choices each: once the typing stops.)
    clearTimeout(filtersLater);
    if (typing) filtersLater = window.setTimeout(() => fillFilters(searched), 250);
    else fillFilters(searched);
    const shown = searched.filter((g) => passes(g)).map((g) => g.game);
    const total = all.length;
    count.textContent = `${shown.length} of ${total} game${total === 1 ? "" : "s"}`;
    if (shown.length) {
      rows.show(shown);
      return;
    }
    const none = !isPlayed(platform)
      ? `No games in the library's ${platform}/games/ directory.`
      : me
        ? `No games in the library's ${platform}/games/ directory, nor from this computer.`
        : isCartridgeConsole(platform)
          ? "No game from this computer yet: add some. They stay on your computer, kept in this browser."
          : "No disc from this computer yet: add one. It stays on your computer; the browser reads it as the game runs.";
    rows.say(total ? "No game matches the search and filters." : none);
  };
  const th = (key: SortKey, label: string, cls = "") => {
    const active = key === sortKey;
    return h(
      "th",
      {
        class: `sortable${active ? " sorted" : ""}${cls ? ` ${cls.slice(1)}` : ""}`,
        onclick: () => {
          if (sortKey === key) sortAsc = !sortAsc;
          else [sortKey, sortAsc] = [key, true];
          renderGames(platform, kind);
        },
        "aria-sort": active ? (sortAsc ? "ascending" : "descending") : "none",
      },
      label,
      active ? h("span.arrow", {}, sortAsc ? " ▲" : " ▼") : null,
    );
  };
  const search = h("input.search", {
    type: "search",
    placeholder: "Search title, genre, developer, serial…",
    value: searchText,
    oninput: (e: Event) => {
      searchText = (e.target as HTMLInputElement).value;
      fill(true);
    },
  });
  const rescan = h(
    "button.ghost",
    {
      title: "Rescan the library for new or removed files",
      onclick: async () => {
        // The server answers once the scan is done (seconds, on network
        // storage).
        rescan.disabled = true;
        rescan.textContent = "Rescanning…";
        try {
          await api.rescan();
          await load();
          renderGames(platform, kind);
        } finally {
          rescan.disabled = false;
          rescan.textContent = "Rescan";
        }
      },
    },
    "Rescan",
  ) as HTMLButtonElement;
  const table = h(
    "table.games",
    {},
    h(
      "thead",
      {},
      h(
        "tr",
        {},
        h("th.col-cover", {}, ""),
        th("title", "Game"),
        th("year", "Released", ".col-year"),
        th("genre", "Genre", ".col-genre"),
        th("developer", "Developer", ".col-dev"),
        th("region", "Region", ".col-region"),
        th("verified", "Dump", ".col-verified"),
      ),
    ),
  );
  const rows = new LongList<GameListItem>(table, gameRow);
  order();
  fill();
  if (isDiscConsole(platform)) void localDiscs(platform).then(async (discs) => {
    if (!discs.length) return;
    locals = discs.map((d) => localItem(d, null));
    order();
    fill();
    // Their names, regions and details, from the catalog by serial.
    const entries = await Promise.all(discs.map((d) => (d.serial ? catalogOf(platform, d.serial) : Promise.resolve(null))));
    locals = discs.map((d, i) => localItem(d, entries[i] ?? null));
    if (!document.body.contains(table)) return;
    order();
    fill();
  });
  // (Among the releases: what they are is not sorted further.)
  if (isCartridgeConsole(platform) && kind === "release") void localRoms(platform).then(async (roms) => {
    if (!roms.length) return;
    locals = roms.map((r) => localRomItem(r, null));
    order();
    fill();
    const entries = await Promise.all(roms.map((r) => (r.known ? catalogOf(platform, r.hash) : Promise.resolve(null))));
    locals = roms.map((r, i) => localRomItem(r, entries[i] ?? null));
    if (!document.body.contains(table)) return;
    order();
    fill();
  });
  app.replaceChildren(
    header("games", search, ...(me?.role === "admin" ? [rescan] : [])),
    h(
      "main.page",
      {},
      h(
        "div.page-head",
        {},
        h("h1", {}, "Games"),
        count,
      ),
      ...gamesTabs(platform),
      filterBar,
      platform === "ps2"
        ? h("p.muted.small.console-note", {}, "The PlayStation 2 is the heaviest console here: some games are slow on a modest computer, and a few do not run yet.")
        : !isPlayed(platform)
          ? h("p.muted.small.console-note", {}, `Listed only: Texel does not emulate the ${platformName(platform)} yet.`)
          : null,
      table,
      add && h("div.local-section.games-add", {}, addError, addNote, add),
    ),
  );
  search.focus();
}

// The Net Yaroze tab: pictures of the games, taken from them (they have no
// covers), and who made them.
let yarozeSearch = "";
let yarozeAuthor = "";
let yarozeByAuthor = false;

function renderYaroze() {
  stopPlayer();
  show("ps1");
  yarozeShown = true;
  const all = gamesOf("yaroze");
  const count = h("span.count");
  const grid = h("div.yaroze-grid");
  const by = (g: Game) => g.author ?? "";
  const fill = () => {
    const words = yarozeSearch.trim().toLowerCase().split(/\s+/);
    const shown = all
      .filter((g) => !yarozeAuthor || g.author === yarozeAuthor)
      .filter((g) => words.every((w) => `${g.title} ${by(g)}`.toLowerCase().includes(w)))
      // Without an author: last.
      .sort((a, b) => (yarozeByAuthor && (Number(!a.author) - Number(!b.author) || by(a).localeCompare(by(b)))) || a.title.localeCompare(b.title));
    count.textContent = `${shown.length} of ${all.length} game${all.length === 1 ? "" : "s"}`;
    grid.replaceChildren(...(shown.length ? shown.map(yarozeCard) : [h("p.empty", {}, all.length ? "No game matches." : "No Net Yaroze games in the library.")]));
  };
  const counts = new Map<string, number>();
  for (const g of all) if (g.author) counts.set(g.author, (counts.get(g.author) ?? 0) + 1);
  const author = h(
    "select",
    {
      class: yarozeAuthor ? "filter active" : "filter",
      "aria-label": "Author",
      onchange: () => {
        yarozeAuthor = author.value;
        author.classList.toggle("active", !!yarozeAuthor);
        fill();
      },
    },
    h("option", { value: "" }, "Author: any"),
    ...[...counts.keys()]
      .sort((a, b) => a.localeCompare(b))
      .map((name) => h("option", { value: name, selected: name === yarozeAuthor }, `${name} (${counts.get(name)})`)),
  ) as HTMLSelectElement;
  const order = h(
    "select.filter",
    {
      "aria-label": "Sort by",
      onchange: () => {
        yarozeByAuthor = order.value === "author";
        fill();
      },
    },
    h("option", { value: "title" }, "By title"),
    h("option", { value: "author", selected: yarozeByAuthor }, "By author"),
  ) as HTMLSelectElement;
  const search = h("input.search", {
    type: "search",
    placeholder: "Search title, author…",
    value: yarozeSearch,
    oninput: (e: Event) => {
      yarozeSearch = (e.target as HTMLInputElement).value;
      fill();
    },
  });
  fill();
  app.replaceChildren(
    header("games", search),
    h(
      "main.page",
      {},
      h("div.page-head", {}, h("h1", {}, "Games"), count),
      ...gamesTabs("yaroze"),
      h("p.muted.small.console-note", {}, YAROZE_EXPLAINED),
      h("div.filters", { role: "group", "aria-label": "Filters" }, author, order),
      grid,
    ),
  );
  search.focus();
}

const YAROZE_EXPLAINED =
  "The Net Yaroze was a black PlayStation Sony sold to hobbyists from 1997, with what it takes to make games for it. These are theirs: games, demos and experiments.";

function yarozeCard(g: GameListItem) {
  return h(
    "a.yaroze-card",
    { href: `#/game/${g.id}`, title: g.error ?? "" },
    h("div.yaroze-picture", {}, cover(g)),
    h("div.yaroze-title", {}, g.title),
    h("div.muted.small", {}, g.error ? "Cannot be played" : (g.author ?? "")),
  );
}

function gameRow(g: GameListItem) {
  const d = g.details;
  const tags = parseTags(g.tags);
  const versions = "versions" in g ? (g as CartridgeTitle).versions : 0;
  const regions = regionsOf(g);
  const href = `#/game/${g.id}`;
  const description = firstSentence(d?.summary) || (d?.tagline ? `${d.tagline[0]?.toUpperCase()}${d.tagline.slice(1)}.` : "");
  return h(
    "tr",
    { onclick: (e: MouseEvent) => !(e.target as Element).closest("a") && (location.hash = href) },
    // The PlayStation's and the Dreamcast's are CD cases, the others taller
    // than wide.
    h("td.col-cover", {}, h(!["ps1", "dreamcast"].includes(g.console) ? "div.thumb.tall" : "div.thumb", {}, cover(g, "boxart", "cover", true))),
    h(
      "td",
      {},
      h("a.game-title", { href }, shownTitle(g.title)),
      tags.other.length || g.discs.length || versions > 1
        ? h(
            "span.small-tags",
            {},
            ...tags.other.filter((t) => !t.tag.startsWith("Disc ")).map((t) => h("span.tag", { title: t.note ?? "" }, t.tag)),
            g.discs.length ? discsTag(g) : null,
            versions > 1 ? h("span.tag", { title: "Its regions, revisions and re-releases: on the game's page" }, `${versions} versions`) : null,
          )
        : null,
      g.serial ? h("div.serial", {}, g.serial) : null,
      description ? h("div.desc", {}, description) : null,
    ),
    h("td.col-year", {}, year(d?.releaseDate)),
    h("td.col-genre", {}, d?.genres.join(", ") ?? ""),
    h("td.col-dev", { title: d?.publishers.length ? `Published by ${d.publishers.join(", ")}` : "" }, d?.developers.join(", ") ?? ""),
    h(
      "td.col-region",
      {},
      h("div", { title: regions.join(", ") }, regions.length > 4 ? `${regions.slice(0, 3).join(", ")} +${regions.length - 3}` : regions.join(", ") || "—"),
      tags.languages.length ? h("div.muted.small", { title: tags.languages.join(", ") }, `${tags.languages.length} language${tags.languages.length > 1 ? "s" : ""}`) : null,
    ),
    h("td.col-verified", {}, isLocal(g) ? localBadge(g.console) : verifyBadge(g)),
  );
}

// --- Game page ------------------------------------------------------------------------

function fact(label: string, value: Child | string[] | null | undefined) {
  if (value === null || value === undefined || value === "" || (Array.isArray(value) && !value.length)) return null;
  const text = Array.isArray(value) ? value.join(", ") : value;
  return h("div.fact", {}, h("dt", {}, label), h("dd", {}, text));
}

/** Why a game has no description: none was found, or none could be looked for. */
const noDescription = (g: GameDetail) =>
  g.detailsRefused
    ? "No description yet: Wikipedia takes no more questions from this server for now. Texel asks again when this page is opened in some 15 minutes."
    : "No description found for this game.";

/** Seconds before asking again for details still being looked up. */
const ASK_AGAIN = [1, 2, 3, 6, 12];

/** The parts of a game's page that say what others know of it: on the page
 * from the start, and replaced once looked up. */
interface About {
  tagline: HTMLElement;
  description: HTMLElement;
  facts: HTMLElement;
}

/** `none`: what to say without a description. */
function about(d: Details | null, none: string, facts: (Node | null)[]): About {
  return {
    tagline: h("p.tagline", { hidden: !d?.tagline }, d?.tagline ? `${d.tagline[0]?.toUpperCase()}${d.tagline.slice(1)}` : ""),
    description: d?.summary
      ? h(
          "div.description",
          {},
          ...d.summary.split(/\n+/).map((p) => h("p", {}, p)),
          h("p.source", {}, "From ", d.wikipediaUrl && d.summarySource === "Wikipedia" ? external(d.wikipediaUrl, "Wikipedia") : (d.summarySource ?? "?"), d.summarySource === "Wikipedia" ? " (CC BY-SA)" : ""),
        )
      : h("p.muted", {}, none),
    facts: h("dl.facts", {}, ...facts),
  };
}

const LOOKING = "Looking for a description…";

/** What others say of a game, among its facts. */
const detailFacts = (d: Details | null) => [
  fact("Released", formatDate(d?.releaseDate)),
  fact("Genre", d?.genres),
  fact("Modes", d?.modes),
  fact("Developer", d?.developers),
  fact("Publisher", d?.publishers),
  fact("Rating", d?.rating ? `${d.rating.toFixed(0)}/100 (IGDB)` : null),
];

/** Pages about the game. */
const detailSources = (d: Details | null) => [
  d?.wikipediaUrl ? external(d.wikipediaUrl, "Wikipedia") : null,
  d?.igdbUrl ? external(d.igdbUrl, "IGDB") : null,
];

function sourcesFact(sources: (HTMLAnchorElement | null)[]) {
  const all = sources.filter((x) => x !== null);
  return fact("Sources", all.length ? h("span.links", {}, ...all.flatMap((a, i) => (i ? [" · ", a] : [a]))) : null);
}

/** Asks again until the details are there, and puts them in their place,
 * if the page is still the one shown. */
async function fillIn<T extends { detailsPending: boolean }>(shown: About, ask: () => Promise<T | null>, draw: (now: T) => About) {
  for (const seconds of ASK_AGAIN) {
    await new Promise((done) => setTimeout(done, seconds * 1000));
    if (!document.body.contains(shown.description)) return;
    const now = await ask().catch(() => null);
    if (!now || now.detailsPending) continue;
    const drawn = draw(now);
    shown.tagline.replaceWith(drawn.tagline);
    shown.description.replaceWith(drawn.description);
    shown.facts.replaceWith(drawn.facts);
    return;
  }
  shown.description.textContent = "No description found for this game yet.";
}

async function renderGame(id: string) {
  if (id.startsWith("local-")) return renderLocalGame(id.slice(6));
  stopPlayer();
  app.replaceChildren(header("games"), h("main.page", {}, h("p.empty", {}, "Loading…")));
  let g: GameDetail;
  try {
    g = await api.game(id);
  } catch (e) {
    app.replaceChildren(header("games"), h("main.page", {}, h("p.error", {}, String(e))));
    return;
  }
  show(g.console);
  yarozeShown = g.netYaroze;
  const cartridge = isCartridges(g.console);
  // Redump lists what was sold: it has nothing to say of the others.
  const byHobbyist = g.netYaroze && !g.name;

  const tags = parseTags(g.tags);
  const size = g.files.reduce((a, f) => a + f.size, 0);
  const draw = (g: GameDetail) =>
    about(
      g.details,
      g.detailsPending ? LOOKING : byHobbyist ? "Made with the Net Yaroze, Sony's PlayStation kit for hobbyists (1997)." : noDescription(g),
      [
        fact("Author", g.author),
        ...detailFacts(g.details),
        fact("Languages", tags.languages),
        fact("Region", gameRegion(g) ? regionName(gameRegion(g)!) : null),
        fact(
          "Discs",
          g.discs.length
            ? h(
                "span.links",
                {},
                ...[
                  ...g.discs.map((d) => ({ number: d.number, el: d.id === g.id ? h("strong", {}, `Disc ${d.number}`) : h("a.external", { href: `#/game/${d.id}` }, `Disc ${d.number}`) })),
                  ...g.missingDiscs.map((n) => ({ number: n, el: h("span.muted", { title: "Not in the library" }, `Disc ${n} (missing)`) })),
                ]
                  .sort((a, b) => a.number - b.number)
                  .flatMap(({ el }, i) => (i ? [" · ", el] : [el])),
              )
            : null,
        ),
        fact("Serial", g.serial),
        fact(isDiscConsole(g.console) ? "Volume" : "Name on the disc", g.volumeId),
        fact("Versions", g.versions.length > 1 ? versionsList(g) : null),
        fact(cartridge ? "No-Intro name" : "Redump name", g.name),
        fact("Image", `${g.files.length} file${g.files.length > 1 ? "s" : ""}, ${formatSize(size)} · ${g.path}`),
        sourcesFact([
          ...detailSources(g.details),
          byHobbyist || cartridge ? null : external(`http://redump.org/discs/quicksearch/${encodeURIComponent((isDiscConsole(g.console) && g.serial) || g.title)}/`, "Redump"),
          // From the game's YAML file.
          ...Object.entries(g.links).map(([name, url]) => external(url, name)),
        ]),
      ],
    );
  const shown = draw(g);
  const overridesError = g.overridesError
    ? h("p.warn-text", {}, `The game's YAML file is not used: ${g.overridesError}`)
    : null;

  app.replaceChildren(
    header("games"),
    h(
      "main.page.game",
      {},
      h(
        "aside.game-side",
        {},
        h(byHobbyist ? "div.detail-cover.yaroze" : "div.detail-cover", {}, cover(g)),
        h("div.shots", {}, cover(g, "title", "shot"), cover(g, "snap", "shot")),
      ),
      h(
        "div.game-main",
        {},
        h("h1", {}, shownTitle(g.title)),
        g.serial ? h("div.serial", {}, g.serial) : null,
        shown.tagline,
        h(
          "div.tags",
          {},
          ...tags.regions.map((r) => h("span.tag.region", {}, r)),
          ...tags.other.map((t) => h("span.tag", { title: t.note ?? "" }, t.tag)),
          byHobbyist ? h("span.tag.region", {}, "Net Yaroze") : verifyBadge(g),
        ),
        shown.description,
        overridesError,
        shown.facts,
        isPlayable(g)
          ? playSection(g)
          : isCartridgeConsole(g.console) && g.files.length && !g.error
            ? cartridgePlaySection(g.id, g.console, gameSave(g))
            : h("section.panel", {}, h("h2", {}, "Play"), h("p.muted", {}, `Texel does not emulate the ${platformName(g.console)} yet: this game is listed only.`)),
        byHobbyist && !g.error ? null : verificationSection(g),
      ),
    ),
  );
  if (g.detailsPending) void fillIn(shown, () => api.game(id), draw);
}

/** A cartridge's versions: regions, revisions, re-releases. */
function versionsList(g: GameDetail) {
  return h(
    "ul.versions",
    {},
    ...g.versions.map((v) => {
      const name = v.tags.join(" · ") || "No details";
      return h("li", {}, v.id === g.id ? h("strong", {}, name) : h("a.external", { href: `#/game/${v.id}` }, name));
    }),
  );
}

/** A disc from this computer's page, as a library game's: its catalog
 * details, and how it plays (BIOS, memory cards: a user's on the server,
 * a visitor's in this browser). */
async function renderLocalGame(hash: string) {
  stopPlayer();
  app.replaceChildren(header("games"), h("main.page", {}, h("p.empty", {}, "Loading…")));
  if (hash.startsWith("rom-")) return renderLocalRom(hash);
  const d = await local.get("discs", hash).catch(() => undefined);
  if (!d) {
    location.hash = gamesHash();
    return;
  }
  show(d.console);
  yarozeShown = false;
  const entry = d.serial ? await catalogOf(d.console, d.serial) : null;
  const g = localItem(d, entry);
  const tags = parseTags(g.tags);
  const error = h("p.error", { hidden: true, role: "alert" });
  const fail = (e: unknown) => {
    error.textContent = e instanceof Error ? e.message : String(e);
    error.hidden = false;
  };
  const where = d.archive ? d.archive.file : d.names.length > 1 ? `${d.names.length} files` : (d.names[0] ?? "");
  const draw = (now: CatalogDetails | null) =>
    about(
      now?.details ?? null,
      now?.detailsPending ? LOOKING : d.serial ? "No description found for this game." : "No serial on this disc: the catalog does not know it.",
      [
        ...detailFacts(now?.details ?? null),
        fact("Languages", tags.languages),
        fact("Region", gameRegion(g) ? regionName(gameRegion(g)!) : null),
        fact("Serial", g.serial),
        fact("Volume", d.volumeId),
        fact("Redump name", g.name),
        fact("Image", `${where}, ${sizeText(d.size)}${d.sbi ? ", with LibCrypt data" : ""} · on this computer`),
        sourcesFact([
          ...detailSources(now?.details ?? null),
          external(`http://redump.org/discs/quicksearch/${encodeURIComponent((isDiscConsole(g.console) && g.serial) || g.title)}/`, "Redump"),
        ]),
      ],
    );
  const shown = draw(entry);

  // How it plays.
  const saveId = localSaveId(d);
  const biosSelect = await discBiosSelect({ libraryBios: libraryBiosOf }, d, () => (play.disabled = !biosSelect.value));
  const last = me ? await api.lastUsed(saveId).catch(() => null) : null;
  const slots = me ? cardSlots(d.console, last?.lastCards ?? [null, null], d.title) : null;
  const cardFields = me ? [] : await discCardSelects(d);
  const play = h(
    "button.primary",
    {
      disabled: !biosSelect.value,
      onclick: () => {
        error.hidden = true;
        void (async () => {
          if (slots) {
            const cards = await slots.value();
            await api.setGameCards(saveId, cards).catch(() => undefined);
            void api.setBios(saveId, serverBios(biosSelect.value)).catch(() => undefined);
          }
          const files = await reopen(d);
          if (files) playLocal(d, files);
        })().catch(fail);
      },
    },
    "Play",
  ) as HTMLButtonElement;
  const forget = h(
    "button.ghost.small-button",
    {
      title: me
        ? "Forget this disc in this browser: its files stay on your computer, its saves on your account."
        : "Forget this disc in this browser: its files stay on your computer; its save states here go.",
      onclick: () => {
        if (!confirm(`Forget "${d.title}" in this browser?`)) return;
        void forgetDisc(d).then(() => (location.hash = `#/games/${d.console}`), fail);
      },
    },
    "Forget",
  );
  const moved = me ? await browserStates(d, saveId, fail) : null;

  app.replaceChildren(
    header("games"),
    h(
      "main.page.game",
      {},
      h(
        "aside.game-side",
        {},
        h("div.detail-cover", {}, cover(g)),
        d.serial ? h("div.shots", {}, cover(g, "title", "shot"), cover(g, "snap", "shot")) : null,
      ),
      h(
        "div.game-main",
        {},
        h("h1", {}, shownTitle(g.title)),
        g.serial ? h("div.serial", {}, g.serial) : null,
        shown.tagline,
        h(
          "div.tags",
          {},
          ...tags.regions.map((r) => h("span.tag.region", {}, r)),
          ...tags.other.map((t) => h("span.tag", { title: t.note ?? "" }, t.tag)),
          localBadge(g.console),
        ),
        shown.description,
        shown.facts,
        h(
          "section.panel",
          {},
          h("div.panel-head", {}, h("h2", {}, "Play"), play),
          error,
          h("label.local-field", {}, h("span", {}, "BIOS"), biosSelect),
          slots ? slots.element : null,
          ...cardFields,
          h(
            "p.muted.small",
            {},
            me
              ? "Its memory cards and save states are kept by the server, as a library game's (by its serial: shared with the library's copies). "
              : "Its memory cards and save states stay in this browser. ",
            d.handles ? "Play asks for the browser's permission to read it again." : "Play asks for its files again (this browser cannot keep access to them).",
          ),
          moved,
          h("div.local-actions", {}, forget),
        ),
      ),
    ),
  );
  if (entry?.detailsPending) void fillIn(shown, () => catalogOf(d.console, d.serial!), draw);
}

/** A user's save states of a disc kept in this browser (from before they
 * went to the server): moved to their account on request. */
async function browserStates(d: LocalDisc, saveId: string, fail: (e: unknown) => void): Promise<HTMLElement | null> {
  const states = await local.statesOf(d.hash).catch(() => []);
  if (!states.length) return null;
  const n = states.length;
  const line = h("p.small", {}, `${n} save state${n === 1 ? "" : "s"} of this disc ${n === 1 ? "is" : "are"} in this browser. `);
  const move = h(
    "button.ghost.small-button",
    {
      title: "Replaces your account's states in the same slots",
      onclick: () => {
        move.disabled = true;
        void (async () => {
          for (const st of states) {
            const url = `/api/games/${encodeURIComponent(saveId)}/states/${st.slot}`;
            const r = await fetch(`${url}?bios=${encodeURIComponent(serverBios(st.bios))}`, { method: "PUT", body: st.state as Uint8Array<ArrayBuffer> });
            if (!r.ok) throw new Error(`moving slot ${st.slot}: HTTP ${r.status}`);
            if (st.shot) await fetch(`${url}/screenshot`, { method: "PUT", body: st.shot });
            await local.remove("states", st.key);
          }
          line.textContent = "Moved to your account.";
        })().catch((e: unknown) => {
          move.disabled = false;
          fail(e);
        });
      },
    },
    "Move them to your account",
  ) as HTMLButtonElement;
  line.append(move);
  return line;
}

const SHADES_KEY = "texel.gb.shades";
const SHADES: readonly Shades[] = ["greens", "greys", "color", "super"];
/** Games for both of them, on a Super Game Boy rather than a Game Boy
 * Color. */
const SUPER_KEY = "texel.gbc.super";
const BOOT_KEY = "texel.gb.boot";
const ADVANCE_BOOT_KEY = "texel.gba.boot";
/** The Game Boy Advance's own BIOS, which Texel's stands in for otherwise:
 * its id, 16 digits of its SHA-1. */
const ADVANCE_BIOS = "300c20df6731a339";

/** How Game Boy games start, in this browser: the colours of the old ones,
 * and whether by the console's own start. */
function gameBoyChoices(): { shades: Shades; boot: boolean } {
  let kept: string | null = null;
  try {
    kept = localStorage.getItem(SHADES_KEY);
  } catch {
    // No storage: the first Game Boy's.
  }
  return { shades: SHADES.find((x) => x === kept) ?? "greens", boot: loadFlag(BOOT_KEY, false) };
}

function saveShades(shades: Shades) {
  try {
    localStorage.setItem(SHADES_KEY, shades);
  } catch {
    // Private mode: not remembered.
  }
}

/** The consoles' boot ROMs in the library (the usual ones, not another
 * model's or a prototype's). */
function bootRoms(): BootRoms {
  const of = (console: Platform, name: RegExp) => listedBios.find((b) => b.console === console && name.test(biosFileName(b.file)))?.id ?? null;
  return {
    gb: of("gb", /^\[BIOS\] Nintendo Game Boy Boot ROM \(World\)( \(Rev \w+\))?\.\w+$/),
    gbc: of("gbc", /^\[BIOS\] Nintendo Game Boy Color Boot ROM \(World\)( \(Rev \w+\))?\.\w+$/),
    gba: listedBios.find((b) => b.id === ADVANCE_BIOS)?.id ?? null,
  };
}

/** The programs of the Super Nintendo cartridges' own chips in the library,
 * by name ("DSP1 B"). */
function chipPrograms(): Record<string, string> {
  const found: Record<string, string> = {};
  for (const b of listedBios) {
    const name = b.console === "snes" && /^(\w+(?: B)?) \([^)]*\) \(Enhancement Chip\)/.exec(biosFileName(b.file))?.[1];
    if (name) found[name] = b.id;
  }
  return found;
}

/** A cartridge from this computer's page. */
async function renderLocalRom(hash: string) {
  const r = await local.get("roms", hash).catch(() => undefined);
  if (!r) {
    location.hash = gamesHash();
    return;
  }
  show(r.console);
  yarozeShown = false;
  const entry = r.known ? await catalogOf(r.console, r.hash) : null;
  const g = localRomItem(r, entry);
  const saved = me ? { savedAt: (await api.lastUsed(r.hash).catch(() => null))?.savedAt ?? null } : null;
  const tags = parseTags(g.tags);
  const draw = (now: CatalogDetails | null) =>
    about(
      now?.details ?? null,
      now?.detailsPending
        ? LOOKING
        : r.known
          ? "No description found for this game."
          : "No-Intro's catalogue does not know this file: homebrew, a changed copy, or a bad one.",
      [
        ...detailFacts(now?.details ?? null),
        fact("Languages", tags.languages),
        fact("Region", gameRegion(g) ? regionName(gameRegion(g)!) : null),
        fact("No-Intro name", g.name),
        fact("File", `${r.file}, ${formatSize(r.size)} · on this computer`),
        sourcesFact(detailSources(now?.details ?? null)),
      ],
    );
  const shown = draw(entry);
  const forget = h(
    "button.ghost.small-button",
    {
      title: me
        ? "Removes this game from this browser: its file stays on your computer, its saves on your account."
        : "Removes this game from this browser, with its saves and save states: its file stays on your computer.",
      onclick: () => {
        if (!confirm(`Forget "${r.title}" in this browser${me ? "" : ", with its saves"}?`)) return;
        void forgetRom(r.hash).then(() => (location.hash = `#/games/${r.console}`));
      },
    },
    "Forget",
  );
  app.replaceChildren(
    header("games"),
    h(
      "main.page.game",
      {},
      h(
        "aside.game-side",
        {},
        h("div.detail-cover", {}, cover(g)),
        r.known ? h("div.shots", {}, cover(g, "title", "shot"), cover(g, "snap", "shot")) : null,
      ),
      h(
        "div.game-main",
        {},
        h("h1", {}, shownTitle(g.title)),
        shown.tagline,
        h(
          "div.tags",
          {},
          ...tags.regions.map((x) => h("span.tag.region", {}, x)),
          ...tags.other.map((t) => h("span.tag", { title: t.note ?? "" }, t.tag)),
          localBadge(r.console),
        ),
        shown.description,
        shown.facts,
        cartridgePlaySection(
          g.id,
          r.console,
          localRomSave(r, saved),
          h("p.muted.small", {}, me ? "Its saves and save states are kept in your account." : "Its saves and save states stay in this browser."),
          h("div.local-actions", {}, forget),
        ),
      ),
    ),
  );
  if (entry?.detailsPending) void fillIn(shown, () => catalogOf(r.console, r.hash), draw);
}

/** The Play section of a cartridge's page. */
function cartridgePlaySection(id: string, platform: CartridgeConsole, ...below: (Node | null)[]) {
  const { shades, boot } = gameBoyChoices();
  const options: [Shades, string][] = [
    ["greens", "The first Game Boy's greens"],
    ["greys", "Greys"],
    ["color", "As on a Game Boy Color"],
    ["super", "As on a Super Game Boy, with the game's frame if it has one"],
  ];
  const onSuper = h("input", { type: "checkbox", checked: loadFlag(SUPER_KEY, false), onchange: () => saveFlag(SUPER_KEY, onSuper.checked) }) as HTMLInputElement;
  const select = h(
    "select.card-slot",
    { onchange: () => saveShades(select.value as Shades) },
    ...options.map(([value, label]) => h("option", { value, selected: value === shades }, label)),
  ) as HTMLSelectElement;
  const advance = h("input", { type: "checkbox", checked: loadFlag(ADVANCE_BOOT_KEY, false), onchange: () => saveFlag(ADVANCE_BOOT_KEY, advance.checked) }) as HTMLInputElement;
  const start = h("input", { type: "checkbox", checked: boot, onchange: () => saveFlag(BOOT_KEY, start.checked) }) as HTMLInputElement;
  return h(
    "section.panel",
    {},
    h(
      "div.panel-head",
      {},
      h("h2", {}, "Play"),
      h("button.primary", { onclick: () => (location.hash = `#/play/${id}/${platform}`) }, "Play"),
    ),
    h(
      "div.card-slots",
      {},
      platform === "gb" ? h("label", {}, "Colours", select) : null,
      platform === "gbc"
        ? h(
            "label.check",
            { title: "For the games that also run on the first Game Boy: fewer colours, and a frame around the picture where the game has one." },
            onSuper,
            "On a Super Game Boy, if the game allows",
          )
        : null,
      (platform === "gb" || platform === "gbc") && bootRoms()[platform]
        ? h(
            "label.check",
            { title: "The logo and its chime, from your console's boot ROM. Cartridges with a wrong logo stop there, as on the console." },
            start,
            "Start with the console's logo",
          )
        : null,
      platform === "gba" && bootRoms().gba
        ? h(
            "label.check",
            { title: "Your console's BIOS instead of Texel's: its logo and chime, and the music of the few games that take their music player from it. In a room, everyone's console starts with it." },
            advance,
            "Start with the console's own BIOS",
          )
        : null,
    ),
    ...below,
  );
}

/** A disc of a console Texel emulates. */
const isPlayable = (g: GameDetail): g is GameDetail & { console: DiscConsole } => isDiscConsole(g.console);

function playSection(g: GameDetail & { console: DiscConsole }) {
  const list = biosesFor(g);
  const preferred = preferredBios(list);
  // The game's own BIOS (last started with, or its save states'), else the usual choice.
  let selected = (list.some((b) => b.id === g.lastBios) ? g.lastBios : null) ?? defaultBios(g)?.id ?? "";
  // The memory cards it starts with (a new one named after it, if the
  // user has none).
  const slots = cardSlots(g.console, g.lastCards, g.title);
  const playError = h("p.error", { hidden: true, role: "alert" });
  const play = h(
    "button.primary",
    {
      disabled: !list.length || !!g.error,
      onclick: async () => {
        play.disabled = true;
        playError.hidden = true;
        try {
          const cards = await slots.value();
          rememberBios(selected);
          void api.setBios(g.id, selected).catch(() => undefined);
          void api.setGameCards(g.id, cards).catch(() => undefined);
          location.hash = `#/play/${g.id}/${selected}/${slotsParam(cards)}`;
        } catch (e) {
          playError.textContent = `The memory card could not be created: ${String(e)}`;
          playError.hidden = false;
          play.disabled = false;
        }
      },
    },
    "Play",
  ) as HTMLButtonElement;
  const rank = { best: 0, match: 1, any: 2, mismatch: 3 };
  const ranked = list
    .map((b) => ({ b, rel: biosRelevance(b, g, preferred) }))
    .sort((x, y) => rank[x.rel.level] - rank[y.rel.level] || (biosDate(y.b) ?? "").localeCompare(biosDate(x.b) ?? ""));
  const mismatches = ranked.some((r) => r.rel.level === "mismatch");
  const rows = ranked.map(({ b, rel }) => {
    const radio = h("input", { type: "radio", name: "bios", value: b.id, checked: b.id === selected });
    const row = h(
      `tr.${rel.level}`,
      {
        onclick: () => {
          selected = b.id;
          radio.checked = true;
          rows.forEach((r) => r.classList.toggle("selected", r === row));
        },
      },
      h("td.pick", {}, radio),
      h("td", {}, h("div.bios-name", {}, biosName(b)), h("div.muted.small", {}, b.file)),
      h("td.pick-region", {}, b.region === "any" ? "Region-free" : b.region),
      h("td", {}, biosBadge(b)),
      h("td.relevance", {}, rel.text),
    );
    if (b.id === selected) row.classList.add("selected");
    return row;
  });
  return h(
    "section.panel",
    {},
    h("div.panel-head", {}, h("h2", {}, "Play"), play),
    playError,
    slots.element,
    list.length
      ? h(
          "table.bios-pick",
          {},
          h(
            "thead",
            {},
            h(
              "tr",
              {},
              h("th.pick", {}, ""),
              h("th", {}, "BIOS"),
              h("th.pick-region", {}, "Region"),
              h("th.pick-dump", {}, "Dump"),
              h("th.pick-notes", {}, "For this game"),
            ),
          ),
          h("tbody", {}, ...rows),
        )
      : h("p.error", {}, `No BIOS in the library: add one to ${g.console}/bios/.`),
    g.console === "ps2"
      ? h(
          "p.muted.small",
          {},
          "The game starts directly: the console boots its BIOS, which then runs the game rather than its browser (no logo, " +
            "no region check). Some games are slow on a modest computer, and a few do not run yet. Memory cards and " +
            "save states are kept by the server, as the PlayStation's (a new card is unformatted: the game offers to format it).",
        )
      : null,
    mismatches && g.console === "ps1"
      ? h(
          "p.muted.small",
          {},
          "Greyed out: BIOS images of another region. A real console refuses discs of another region. Here, some combinations " +
            "boot anyway (North American BIOSes boot European discs), but Japanese BIOSes still refuse European discs; some " +
            "games also check the region themselves, and PAL and NTSC games expect different video timings (50 and 60 Hz). " +
            "A region-free BIOS avoids all this.",
        )
      : null,
  );
}

function verificationSection(g: GameDetail) {
  const state = verifyState(g);
  if (isCartridges(g.console)) {
    const rom = g.files[0];
    return h(
      "section.panel",
      {},
      h("div.panel-head", {}, h("h2", {}, "Dump verification"), verifyBadge(g)),
      h("p", {}, verifyExplanation(g)),
      h("p.muted.small", {}, NO_INTRO_EXPLAINED),
      rom ? h("p.small", {}, `${rom.name} · ${formatSize(rom.size)} · CRC-32 `, h("code", {}, rom.crc ?? "?")) : null,
    );
  }
  const short = (s: string | null) => (s ? h("code", { title: s }, `${s.slice(0, 10)}…`) : h("span.muted", {}, "—"));
  const mark = (m: boolean | null) =>
    m === true ? h("span.ok", { title: "Matches" }, "✓") : m === false ? h("span.ko", { title: "Differs" }, "✗") : h("span.muted", {}, "…");
  const countNote =
    g.redumpTracks !== null && g.redumpTracks !== g.files.length
      ? h("p.warn-text", {}, `Redump lists ${g.redumpTracks} tracks for this disc; this image has ${g.files.length} file${g.files.length > 1 ? "s" : ""}.`)
      : null;
  return h(
    "section.panel",
    {},
    h("div.panel-head", {}, h("h2", {}, "Dump verification"), verifyBadge(g)),
    h("p", {}, verifyExplanation(g)),
    h("p.muted.small", {}, REDUMP_EXPLAINED),
    countNote,
    g.sbi
      ? h(
          "p.small",
          {},
          h("strong", {}, "LibCrypt: "),
          "this disc's copy protection checks subchannel data that disc images do not keep. " +
            "Its SBI file, from Redump, provides it: the game runs as from the original disc.",
        )
      : null,
    h(
      "details.tracks",
      { open: state === "mismatch" },
      h("summary", {}, `Tracks (${g.files.length})`),
      h(
        "table.tracks",
        {},
        h("thead", {}, h("tr", {}, h("th", {}, "File"), h("th", {}, "Size"), h("th", {}, "SHA-1"), h("th", {}, "Redump track"), h("th", {}, "Redump SHA-1"), h("th", {}, ""))),
        h(
          "tbody",
          {},
          ...g.files.map((f) =>
            h(
              "tr",
              {},
              h("td", {}, f.name),
              h("td.num", {}, formatSize(f.size)),
              h("td", {}, short(f.sha1)),
              h("td.muted", {}, f.redumpName ?? "—"),
              h("td", {}, short(f.redumpSha1)),
              h("td", {}, mark(f.matches)),
            ),
          ),
        ),
      ),
    ),
  );
}

// --- BIOS page ------------------------------------------------------------------------

const biosesOf = (p: Platform): Bios[] => (p === "ps1" ? biosList : p === "ps2" ? ps2BiosList : listedBios.filter((b) => b.console === p));
/** "[BIOS] Mega-CD (Europe) (Rev A).md" → "Mega-CD (Europe)": the version is in a column. */
const cartridgeBiosName = (b: Bios): string =>
  biosFileName(b.file)
    .replace(/\.[a-z0-9]{2,3}$/i, "")
    .replace(/^\[BIOS\] /, "")
    .replace(/ \((v\d[^)]*|Rev [^)]*|En|Ja|Enhancement Chip)\)/g, "");
/** (None for a console without BIOS images.) */
const biosCount = (p: Platform) => (BIOS_PAGES[p].empty || isCartridges(p) ? biosesOf(p).length : null);

function renderBios(platform: Platform = parsePlatform(undefined)) {
  stopPlayer();
  show(platform);
  const page = BIOS_PAGES[platform];
  const list = biosesOf(platform);
  // (The BIOS a game starts with.)
  const preferred = isDiscConsole(platform) ? preferredBios(list) : new Map<Bios["region"], Bios>();
  const kinds = ["Console", "PSP", "OpenBIOS", "OpenPS2BIOS", "Other"] as const;
  const kindTitles: Record<(typeof kinds)[number], string> = {
    Console: isDiscConsole(platform) ? "Console BIOSes, dumped from Sony hardware" : platform === "snes" ? "Chips and other hardware" : "Console BIOSes",
    PSP: "PSP",
    OpenBIOS: "OpenBIOS",
    OpenPS2BIOS: "OpenPS2BIOS",
    Other: "Other",
  };
  const sorted = [...list].sort(
    (a, b) =>
      kinds.indexOf(biosKind(a)) - kinds.indexOf(biosKind(b)) ||
      page.regions.indexOf(a.region) - page.regions.indexOf(b.region) ||
      (biosDate(a) ?? "").localeCompare(biosDate(b) ?? "") ||
      a.file.localeCompare(b.file),
  );
  const rows = sorted.flatMap((b, i) => {
    const kind = biosKind(b);
    const heading =
      i === 0 || biosKind(sorted[i - 1]!) !== kind ? [h("tr.group-row", {}, h("th", { colSpan: 7 }, kindTitles[kind]))] : [];
    return [...heading, biosRow(b)];
  });
  function biosRow(b: Bios) {
    const { retail, debug } = biosModels(b);
    const isPreferred = preferred.get(b.region)?.id === b.id;
    const n = biosGames(b, games);
    // The version has its own column.
    const known = isDiscConsole(platform) ? retail.join(", ") : (b.model ?? "").replace(/ \([A-Z]+ Revision [^)]*\)$/, "");
    const file = isCartridges(platform) ? cartridgeBiosName(b) : biosFileName(b.file);
    const name = b.variant ?? (isCartridges(platform) ? file : known || file);
    const defaultBadge = isPreferred
      ? h(
          "span.badge.accent",
          {
            title:
              b.region === "any"
                ? "Default BIOS for games of regions without a BIOS of their own"
                : "Default BIOS for games of this region",
          },
          "Default",
        )
      : null;
    // data-label: shown before the value when rows become cards (narrow screens).
    return h(
      "tr",
      {},
      h(
        "td.bios-cell",
        {},
        h("div.bios-name", {}, name, defaultBadge),
        h("div.muted.small", {}, isCartridges(platform) ? b.file.split("#")[0]! : b.file, debug.length ? ` · also ${debug.join(", ")}` : ""),
      ),
      h("td.nowrap.fact-cell", { "data-label": "Version" }, b.version ?? "—"),
      h("td.nowrap.fact-cell", { "data-label": "Date" }, formatDate(biosDate(b)) ?? "—"),
      h("td.nowrap.fact-cell", { title: regionName(b.region), "data-label": "Region" }, b.region === "any" ? "Region-free" : b.region),
      h("td.nowrap.fact-cell", {}, biosBadge(b)),
      h("td.num.fact-cell", { title: "Games in the library this BIOS boots", "data-label": "Games" }, isCartridges(platform) ? "—" : String(n)),
      h(
        "td.relevance.desc-cell",
        {},
        platform === "ps1" ? biosDescription(b, isPreferred) : platform === "ps2" ? ps2BiosDescription(b) : listedBiosDescription(b),
        platform === "ps2" && !b.variant
          ? h("div", {}, h("a.button.ghost.small-button", { href: `#/console/${b.id}` }, "Start the console"))
          : null,
        platform === "ps1" && biosKind(b) === "Console"
          ? h("div", {}, h("a.button.ghost.small-button", { href: `#/console/${b.id}` }, "Start the console"))
          : null,
        page.repo && b.commit && (platform === "ps1" || b.variant === "OpenPS2BIOS")
          ? h(
              "div.small",
              {},
              `Built from ${page.repo[0]} commit `,
              h("a.external.mono", { href: `${page.repo[1]}${b.commit}`, target: "_blank", rel: "noopener noreferrer" }, b.commit.slice(0, 7)),
              ".",
            )
          : null,
        h("div.sha", { title: `SHA-1 ${b.sha1} (click to copy)`, onclick: () => void navigator.clipboard?.writeText(b.sha1) }, `SHA-1 ${b.sha1.slice(0, 12)}…`),
      ),
    );
  }
  const card = ([title, ...content]: (typeof page.cards)[number]) =>
    h(
      "section.info-card",
      {},
      h("h2", {}, title),
      ...content.map((c) =>
        typeof c === "string"
          ? h("p", {}, c)
          : h("ul.regions", {}, ...c.map(([name, text]) => h("li", {}, h("strong", {}, name), " ", text))),
      ),
    );
  const firmware = firmwareList.filter((f) => f.console === platform);
  app.replaceChildren(
    header("bios"),
    h(
      "main.page",
      {},
      h("div.page-head", {}, h("h1", {}, "BIOS"), me && (page.empty || isCartridges(platform)) ? h("span.count", {}, `${list.length} image${list.length === 1 ? "" : "s"}`) : null),
      consoleTabs("bios", platform, me ? biosCount : null),
      h("div.info-cards", {}, ...page.cards.map(card)),
      list.length || !me || !page.empty
        ? null
        : h("p.error", {}, page.empty),
      list.length
        ? h(
            "table.bios-list",
            {},
            h(
              "thead",
              {},
              h(
                "tr",
                {},
                h("th", {}, "BIOS"),
                h("th", {}, "Version"),
                h("th", {}, "Date"),
                h("th", {}, "Region"),
                h("th", {}, "Dump"),
                h("th.num", { title: "Games in the library this BIOS boots" }, "Games"),
                h("th", {}, "Notes"),
              ),
            ),
            h("tbody", {}, ...rows),
          )
        : null,
      firmware.length ? firmwareTable(firmware) : null,
      ...(isDiscConsole(platform) && (me || visitorsAllowed) ? localBios(platform) : []),
    ),
  );
}

/** The BIOS page's files from this computer (and, for visitors, the
 * server's open-source BIOSes, which are theirs too). */
function localBios(platform: DiscConsole): Node[] {
  const error = h("p.error", { hidden: true, role: "alert" });
  const section = localBiosSection(
    platform,
    (e) => {
      error.textContent = e instanceof Error ? e.message : String(e);
      error.hidden = false;
    },
    undefined,
    !me,
  );
  return [
    h("h2", {}, me ? "From this computer" : "Your BIOS"),
    h(
      "p.muted.small",
      {},
      `BIOS files of your own, for discs from this computer: kept in this browser, never sent to the server. ` +
        (me ? "" : `The open-source one is free to use; most games run better with a console's own, dumped from a console you own.`),
    ),
    error,
    section.element,
  ];
}

// --- Player -----------------------------------------------------------------------------

/** Joining a friend's room: a form, or straight in from a link. */
function renderJoin(code: string | undefined) {
  stopPlayer();
  const error = h("p.error", { hidden: true });
  // Signed in: the account's name, as the room will show it.
  const name = h("input.name-input", {
    value: me ? me.name : savedName(),
    placeholder: "Your name",
    maxLength: 24,
    autocomplete: "nickname",
    "aria-label": "Your name",
    readOnly: !!me,
    title: me ? "Your account's name" : "",
  });
  const input = h("input.code-input", {
    value: code ?? "",
    placeholder: "ABC-DEF",
    autocomplete: "off",
    spellcheck: "false",
    "aria-label": "Room code",
  });
  const fail = (text: string) => {
    error.textContent = text;
    error.hidden = false;
  };
  const submit = () => {
    const normalised = input.value.toUpperCase().replace(/[^A-Z0-9]/g, "");
    const who = name.value.trim();
    if (!who) return name.focus();
    if (!normalised) return input.focus();
    if (!me) saveName(who);
    error.hidden = true;
    // Looking the room up gives the cookie that lets in its games.
    api.room(normalised).then(
      (info) => {
        if (info.full) fail("This room is full.");
        else if (room?.code === normalised && room.state === "open") go("#/room");
        else enterRoom(wsUrl(`/api/netplay/join/${encodeURIComponent(normalised)}?name=${encodeURIComponent(who)}`));
      },
      () => fail("No open room has this code: ask for a new one."),
    );
  };
  app.replaceChildren(
    header("join"),
    h(
      "main.join",
      {},
      h("h1", {}, "Join a room"),
      h(
        "p.muted",
        {},
        "A friend opens a room (Play together) and gives you its code. " +
          "The games they start then run in your browser too, in step with theirs.",
      ),
      h(
        "form.join-form",
        {
          onsubmit: (e: Event) => {
            e.preventDefault();
            submit();
          },
        },
        // Signed in, the account's name: not asked.
        me ? null : h("label", {}, "Your name", name),
        h("label", {}, "Room code", input),
        h("button.primary", { type: "submit" }, "Join"),
      ),
      error,
    ),
  );
  // From a link, with a name already known: straight in.
  if (code && name.value.trim()) submit();
  else if (!name.value.trim()) name.focus();
  else input.focus();
}

/** Save states: a button opening a panel of slots (under the player's
 * header), and F5/F9 to save and load slot 1, until the page changes. */
function stateControls(gameOf: () => string, biosOf: () => string, bioses: Bios[], hidden = false, per = "disc") {
  const statesPanel = h(per === "cartridge" ? "div.states-panel.handheld" : "div.states-panel", { hidden: true });
  const renderStates = async () => {
    const id = gameOf();
    const biosId = biosOf();
    let saved: SaveState[] = [];
    try {
      saved = await api.states(id);
    } catch {
      // Shown as empty.
    }
    const slots = [1, 2, 3, 4].map((slot) => {
      const s = saved.find((x) => x.slot === slot);
      const when = s ? formatDateTime(new Date(s.savedAt * 1000)) : "Empty";
      // A state loads only with the BIOS it was saved with.
      const otherBios = s?.bios && s.bios !== biosId ? bioses.find((b) => b.id === s.bios) : undefined;
      const shot = s?.screenshot
        ? h("img.state-shot", { src: `/api/games/${encodeURIComponent(id)}/states/${slot}/screenshot?t=${s.savedAt}`, alt: "" })
        : h("div.state-shot.empty", {}, s ? "" : "Empty");
      return h(
        "div.state-slot",
        {},
        shot,
        h("div.state-meta", {}, h("strong", {}, `Slot ${slot}`), h("span.muted.small", {}, s ? when : "")),
        otherBios ? h("span.small.state-bios", {}, `Saved with ${biosName(otherBios)}`) : null,
        h(
          "div.state-actions",
          {},
          h("button.ghost", { onclick: () => player?.saveState(slot) }, "Save"),
          h(
            "button.ghost",
            {
              disabled: !s || !!otherBios,
              title: otherBios ? `Saved with another BIOS (${biosName(otherBios)}): start the game with it to load this state.` : undefined,
              onclick: () => player?.loadState(slot),
            },
            "Load",
          ),
        ),
      );
    });
    statesPanel.replaceChildren(
      ...slots,
      h("p.muted.small.states-help", {}, `F5 saves to slot 1, F9 loads it. States are kept per ${per}, on the server.`),
    );
  };
  const statesButton = h(
    "button.ghost",
    {
      hidden,
      onclick: () => {
        statesPanel.hidden = !statesPanel.hidden;
        if (!statesPanel.hidden) void renderStates();
      },
    },
    "States",
  );
  const quickKeys = (e: KeyboardEvent) => {
    if ((e.code === "F5" || e.code === "F9") && !statesButton.disabled) {
      e.preventDefault();
      if (e.code === "F5") player?.saveState(1);
      else player?.loadState(1);
    }
  };
  window.addEventListener("keydown", quickKeys);
  window.addEventListener("hashchange", () => window.removeEventListener("keydown", quickKeys), { once: true });
  return { panel: statesPanel, button: statesButton, render: renderStates };
}

/** The fast-forward toggle of a player's bar. */
function fastToggle() {
  const button = h(
    "button.ghost.toggle",
    {
      title: "Fast-forward: runs the game as fast as this machine can, without sound. Off: the console's own speed.",
      "aria-pressed": "false",
      onclick: () => {
        const on = player?.toggleFast() ?? false;
        button.textContent = on ? "Fast-forward: on" : "Fast-forward: off";
        button.setAttribute("aria-pressed", String(on));
      },
    },
    "Fast-forward: off",
  ) as HTMLButtonElement;
  return button;
}

/** Goes back in the game while held. */
function rewindButton() {
  const set = (on: boolean) => () => {
    button.setAttribute("aria-pressed", String(on));
    player?.rewind(on);
  };
  const button = h(
    "button.ghost.toggle",
    {
      title: "Hold to go back in the game, up to a minute (also Q, or a gamepad's left shoulder button).",
      "aria-pressed": "false",
      onpointerdown: (e: PointerEvent) => {
        // (Let go anywhere.)
        button.setPointerCapture(e.pointerId);
        set(true)();
      },
      onpointerup: set(false),
      onpointercancel: set(false),
      onlostpointercapture: set(false),
    },
    "Rewind",
  ) as HTMLButtonElement;
  return button;
}

/** The controls of a player's page: their drawing, and for its bar, on a
 * console whose controller has sticks, the Analog button and the mouse's
 * toggle (with how fast it goes). */
function playerControls(platform: Console) {
  const { sticks, pad } = TRAITS[platform];
  const { view, show } = controlsView(sticks === "always", pad);
  const analog = h(
    "button.ghost.toggle",
    {
      title:
        "The controller's Analog button (also the gamepad's Home button): with it on, the game reads the sticks, and WASD is the left one. " +
        "Games may switch the mode themselves, or lock it.",
      onclick: () => player?.pressAnalog(),
    },
    "Analog: off",
  );
  const mouse = h(
    "button.ghost.toggle",
    {
      hidden: !hasMouse(),
      title:
        "The mouse as the right stick, which turns the camera in most 3D games; left click R1, right click L1, middle click R3. " +
        "Click the picture to capture it, Escape to let it go. For games that read the sticks.",
      onclick: () => {
        if (!player) return;
        player.setMouse(!player.mouse.on);
        showMouse();
      },
    },
    "Mouse: off",
  );
  const speed = h("input", {
    type: "range",
    min: SPEEDS.least,
    max: SPEEDS.most,
    step: SPEEDS.step,
    oninput: () => {
      if (player) player.mouse.speed = Number(speed.value);
    },
  }) as HTMLInputElement;
  const speedRow = h("label.mouse-speed", { hidden: true }, "Mouse speed ", speed);
  const showMouse = () => {
    const on = player?.mouse.on ?? false;
    mouse.textContent = on ? "Mouse: on" : "Mouse: off";
    mouse.setAttribute("aria-pressed", String(on));
    speedRow.hidden = !on;
    speed.value = String(player?.mouse.speed ?? 1);
    show({ mouse: on });
  };
  return {
    buttons: [...(sticks === "button" ? [analog] : []), ...(sticks === "none" ? [] : [mouse])],
    drawing: h("div", {}, view, speedRow),
    /** Once the player is there. */
    showMouse,
    onAnalog: (on: boolean) => {
      analog.textContent = on ? "Analog: on" : "Analog: off";
      analog.setAttribute("aria-pressed", String(on));
      show({ analog: on });
    },
  };
}

/** The WebGPU toggle of a player's bar: for this session, from the
 * setting of the account's page; `drawing`: what the game is drawn with. */
function webgpuToggle(platform: Console) {
  const has = "gpu" in navigator;
  const title = has
    ? "WebGPU: draws the game on the graphics card, faster at higher resolutions. Off: drawn by the processor, for when the " +
      "picture is wrong. For this session, on this device only (in a room, each player chooses their own); your settings say how games start." +
      (platform === "ps2" ? " PlayStation 2 games are much slower without it, and a room goes at its slowest player's pace." : "")
    : "This browser has no WebGPU: the game is drawn by the processor.";
  let on = false;
  const show = (text: string) => {
    button.textContent = `WebGPU: ${text}`;
    button.setAttribute("aria-pressed", String(on));
  };
  const button = h(
    "button.ghost.toggle",
    {
      title,
      // Until the game runs.
      disabled: true,
      "aria-pressed": "false",
      onclick: () => {
        const p = player;
        if (!p) return;
        button.disabled = true;
        show("…");
        void p.setWebgpu(!on).then((error) => {
          button.title = error ? `${title} It could not be changed: ${error}.` : title;
          if (!error) return;
          show("failed");
          setTimeout(() => show(on ? "on" : "off"), 4000);
        });
      },
    },
    "WebGPU: …",
  ) as HTMLButtonElement;
  return {
    button,
    drawing: (webgpu: boolean) => {
      on = webgpu;
      button.disabled = !has;
      show(on ? "on" : "off");
    },
  };
}

/** The disc toggle of a player's bar: the game's disc kept whole on this
 * computer, for this game and in this browser until removed; `kept`: how
 * far it is. */
function discToggle() {
  const title =
    "Downloads the whole disc to this browser while you play, so that the game never waits for the server: for players far from it. " +
    "Kept for the next times, until you remove it here or in your settings.";
  let now: DiscKept | null = null;
  // Removing asks again, on the button: a dialog would stop a room's game.
  let asking: number | undefined;
  const show = () => {
    const on = now?.on ?? false;
    button.setAttribute("aria-pressed", String(on));
    button.title = title;
    if (!now) return;
    const { done, total, error, full } = now;
    const whole = done >= total;
    button.title = `${title} ${on ? `${sizeText(done)} of ${sizeText(total)} here.` : `It takes ${sizeText(total)}.`}`;
    if (error) button.title += ` It stopped: ${error}.`;
    if (full) button.title += " Removing other downloaded discs in your settings makes room, and so may letting this site store data, if the browser asks.";
    if (asking !== undefined) button.textContent = "Remove the disc?";
    else if (error) button.textContent = full ? "No space for the disc" : "Disc: not downloaded";
    else if (!on) button.textContent = "Download disc";
    else button.textContent = whole ? "Disc downloaded" : `Downloading disc: ${Math.floor((100 * done) / total)}%`;
  };
  const button = h(
    "button.ghost.toggle",
    {
      title,
      // Until the game runs.
      disabled: true,
      "aria-pressed": "false",
      onclick: () => {
        // Failed: tried again, unless what is there fills the space.
        if (!now?.on || (now.error && !(now.full && now.done > 0))) {
          button.disabled = true;
          player?.keepDisc(true);
        } else if (asking === undefined) {
          asking = window.setTimeout(() => {
            asking = undefined;
            show();
          }, 4000);
          show();
        } else {
          clearTimeout(asking);
          asking = undefined;
          button.disabled = true;
          player?.keepDisc(false);
        }
      },
    },
    "Download disc",
  ) as HTMLButtonElement;
  return {
    button,
    kept: (kept: DiscKept) => {
      now = kept;
      button.disabled = false;
      show();
    },
  };
}

/** The player's status line: one line (see .status), all of it in its
 * title; errors wrap, to be read whole. */
function showStatus(status: HTMLElement, text: string, error = text.startsWith("Error")) {
  status.textContent = text;
  status.title = text;
  status.classList.toggle("error", error);
}

/** The smoothing toggle of a player's bar. */
function smoothToggle() {
  const show = (on: boolean) => {
    button.textContent = on ? "Smooth: on" : "Smooth: off";
    button.setAttribute("aria-pressed", String(on));
  };
  const button = h("button.ghost.toggle", {
    title: "Smooth: blend pixels when enlarging the picture. Off: sharp, square pixels.",
    onclick: () => {
      if (player) show(player.toggleSmooth());
    },
  });
  show(smoothChosen());
  return button;
}

/** What a player's page has of its own (see `playerPage`). */
interface PageParts {
  platform: Console;
  /** The header's tab, and what plays, named beside it. */
  tab: Page | null;
  now: HTMLElement;
  /** A room's guest: the host runs the game. */
  guest: boolean;
  quit: HTMLElement | null;
  /** The bar's buttons: before the common ones, after them, and those of
   * the picture. */
  first?: Node[];
  actions?: Node[];
  picture?: Node[];
  /** Panels the bar opens, over the screen. */
  panels?: Node[];
  /** Under the controls' drawing. */
  notes: (Node | string)[];
  /** Sections under the controls. */
  below?: Node[];
  /** All the devices here play one controller (now). */
  alone?: () => boolean;
  on?: Partial<Callbacks>;
}

/** A player's page, whatever plays: the screen under a bar with what every
 * console has, the room's chat beside it, the controls below; and its
 * player, not started yet. */
function playerPage(parts: PageParts) {
  const { platform, guest } = parts;
  const traits = TRAITS[platform];
  const status = h("span.status", {}, "Starting…");
  const screen = traits.pixel ? h("div.screen.handheld", { style: `--ratio: ${traits.ratio}` }) : h("div.screen");
  const pause = h("button.ghost", { onclick: () => player?.togglePause() }, "Pause");
  const full = h("button.ghost", { onclick: () => void screen.requestFullscreen() }, "Fullscreen");
  const fast = fastToggle();
  fast.hidden = guest;
  const webgpu = traits.webgpu ? webgpuToggle(platform) : null;
  const controls = playerControls(platform);
  const players = playersPanel(() => player, traits.sticks === "button", parts.alone);
  // In a room: its chat beside the screen, and what would break the
  // members' sync locked.
  const side = h("aside.room-side", { hidden: true, "aria-label": "Room chat" }, h("h2", {}, "Chat"));
  let pageLock: (inRoom: boolean, locked: boolean) => void = () => undefined;
  const lock = () => {
    const inRoom = !!room && room.state !== "ended";
    if (inRoom !== !side.hidden) {
      side.hidden = !inRoom;
      bar.dock(inRoom ? side : null);
    }
    if (inRoom && player?.fast) fast.click();
    fast.disabled = inRoom;
    pageLock(inRoom, guest || (inRoom && room!.members.size > 1));
  };
  app.replaceChildren(
    header(parts.tab, parts.now),
    h(
      "main.player",
      {},
      h(
        "div.player-body",
        {},
        h(
          "div.player-stage",
          {},
          // Controls get their own bar, which wraps on narrow screens.
          h(
            "div.player-bar",
            {},
            status,
            h(
              "div.player-buttons",
              {},
              ...(parts.first ?? []),
              players.button,
              pause,
              fast,
              ...(parts.actions ?? []),
              ...controls.buttons,
              ...(webgpu ? [webgpu.button] : []),
              ...(parts.picture ?? []),
              full,
              reportChip,
              ...(parts.quit ? [parts.quit] : []),
            ),
          ),
          players.panel,
          ...(parts.panels ?? []),
          screen,
        ),
        side,
        h(
          "details.controls",
          { open: true },
          h("summary", {}, "Controls"),
          controls.drawing,
          h("p.controls-notes", {}, ...parts.notes),
        ),
        ...(parts.below ?? []),
      ),
    ),
  );
  const made = new Player(screen, {
    ...parts.on,
    onStatus: (s) => showStatus(status, s),
    onPause: (p) => (pause.textContent = p ? "Resume" : "Pause"),
    onAnalog: controls.onAnalog,
    onDrawing: (onGpu, precise) => {
      webgpu?.drawing(onGpu);
      parts.on?.onDrawing?.(onGpu, precise);
    },
    onNet: (s) => {
      roomNet = s;
      if (room && s.state !== "ended") {
        room.ports = s.ports;
        room.assigned = s.assigned;
      }
      renderBar();
    },
    onNetOut: (data, datagram) => {
      if (!datagram) room?.send(data);
      else if (typeof data !== "string") room?.sendDatagram(data);
    },
  });
  player = made;
  controls.showMouse();
  onRoomChange = lock;
  lock();
  return {
    player: made,
    screen,
    fail: (e: unknown) => showStatus(status, String(e), true),
    lock,
    /** What else to lock in a room (`inRoom`), or once others are in it, or
     * for a guest (`locked`); from now on. */
    onLock: (f: typeof pageLock) => {
      pageLock = f;
      lock();
    },
  };
}

/** The keys of save states, for the controls' notes. */
const stateKeys = () => [h("span.keycap-inline", {}, "F5"), " saves a state to slot 1, ", h("span.keycap-inline", {}, "F9"), " loads it. "];

/** A PlayStation game in the player, with the user's memory `cards` (the
 * game's last ones when not given); `roomGame`: the room's, for a guest
 * (the host's game becomes the room's when it starts one in a room). */
function renderPlayer(id: string, biosId: string, roomGame = false, cards: Slots | null = null) {
  stopPlayer();
  const game = games.find((g) => g.id === id);
  const bios = biosList.find((b) => b.id === biosId);
  if (game) document.title = `${shownTitle(game.title)} · Texel`;
  if (game?.console === "ps2") {
    renderConsole(biosId, game, cards, roomGame);
    return;
  }
  // A guest runs the room's game; a host's game becomes the room's.
  const guest = roomGame && !!room && !room.isHost;
  const smooth = smoothToggle();
  const resolution = h(
    "button.ghost",
    {
      title:
        "Internal resolution: draws 3D at 2 to 4 times the console's resolution, for finer edges. " +
        "Costs CPU: lower it if the game slows down. FMVs and 2D pictures stay at native resolution.",
      onclick: () => {
        if (player) setResolution(player.cycleScale());
      },
    },
    "",
  );
  const setResolution = (scale: number) => (resolution.textContent = `Resolution: ${scale}×`);
  const reset = h("button.ghost", { hidden: guest, onclick: () => player?.reset() }, "Reset");
  // Enhancements: precise geometry, widescreen (16:9).
  const showToggle = (b: Element, label: string, on: boolean) => {
    b.textContent = `${label}: ${on ? "on" : "off"}`;
    b.setAttribute("aria-pressed", String(on));
  };
  const preciseTitle =
    "Precise geometry: draws 3D from the exact positions the console computed, before it rounded them: no wobbling " +
    "polygons, textures in perspective.";
  const precise = h(
    "button.ghost.toggle",
    {
      title: preciseTitle,
      onclick: () => {
        if (player) showToggle(precise, "Precise", player.togglePrecise());
      },
    },
    "",
  ) as HTMLButtonElement;
  const wide = h(
    "button.ghost.toggle",
    {
      title:
        "Widescreen: squeezes 3D so that the picture can be shown 16:9. Works with most 3D games; 2D (menus, text) is " +
        "stretched, and things may appear late at the sides. Not while playing together.",
      onclick: () => {
        if (player) setWide(player.setWidescreen());
      },
    },
    "",
  ) as HTMLButtonElement;
  // Patches can render 16:9 themselves: the picture is then shown so.
  let codesWide = false;
  const setWide = (on: boolean) => {
    showToggle(wide, "Widescreen", on);
    page.screen.classList.toggle("wide", on || codesWide);
  };
  // Cheat and patch codes: a section under the controls, when the game has
  // some (the game stays in view while they are chosen).
  let codesUi: ReturnType<typeof codesPanel> | null = null;
  const codesSlot = h("div");
  const codesSection = h("details.codes", { hidden: true }, h("summary", {}, "Cheats and patches"), codesSlot);
  const codesButton = h(
    "button.ghost",
    {
      hidden: true,
      title: "Cheats and patches (draw distance, 60 fps, widescreen...) for this game, under the controls.",
      onclick: () => {
        codesSection.open = true;
        codesSection.scrollIntoView({ behavior: "smooth", block: "start" });
      },
    },
    "Codes",
  ) as HTMLButtonElement;
  /** A disc's codes in the panel (each disc has its own), none enabled:
   * those of the disc before turned off. */
  const loadCodes = async (gameId: string) => {
    player?.setCodes(null);
    showCodes(null);
    if (playing) playing.codes = null;
    codesUi = null;
    codesSlot.replaceChildren();
    codesButton.hidden = true;
    codesSection.hidden = true;
    const codes = await api.codes(gameId).catch(() => null);
    if (!codes || !(codes.patches.length || codes.cheats.length) || current !== gameId) return;
    codesUi = codesPanel(codes, (s) => {
      showCodes(s);
      player?.setCodes(s);
      if (playing) playing.codes = s;
    });
    codesSlot.replaceChildren(codesUi.panel);
    codesButton.hidden = false;
    codesSection.hidden = false;
    page.lock();
  };
  const showCodes = (set: CodeSet | null) => {
    codesWide = !!set?.wide;
    // A patch doing its own widescreen: not the GTE's too.
    if (set?.noGteWidescreen && player?.widescreen) setWide(player.setWidescreen(false));
    else setWide(player?.widescreen ?? false);
  };
  const disc = discToggle();
  // The disc in the drive, which changes with multi-disc games.
  let current = id;
  playing = { game: id, bios: biosId };
  // Save states: a panel of slots under the header.
  const { panel: statesPanel, button: statesButton, render: renderStates } = stateControls(
    () => current,
    () => biosId,
    biosList,
    guest,
  );
  const discs = game?.discs ?? [];
  const discPicker =
    discs.length && !guest
      ? h(
          "select",
          {
            title: "Change discs: opens the console's lid and closes it on the chosen disc. Do it when the game asks.",
            onchange: (e: Event) => {
              const target = (e.target as HTMLSelectElement).value;
              current = target;
              playing = { game: target, bios: biosId };
              // The disc's own codes, none enabled.
              void loadCodes(target);
              void api.game(target).then((d) => player?.swapDisc(d));
            },
          },
          ...discs.map((d) => h("option", { value: d.id, selected: d.id === id }, `Disc ${d.number}`)),
        )
      : null;
  const now = h("span.now", { title: bios ? biosName(bios) : "" }, game?.title ?? "");
  // A guest stays in the room (out of its game); a guest without an
  // account has nowhere else to go.
  const quit = guest && !me ? null : h("a.button.ghost", { href: guest ? `#/games/ps1` : `#/game/${id}` }, "Quit");
  const page = playerPage({
    platform: "ps1",
    tab: null,
    now,
    guest,
    quit,
    first: discPicker ? [discPicker] : [],
    actions: [reset, statesButton, codesButton],
    picture: [disc.button, resolution, precise, wide, smooth],
    panels: [statesPanel],
    notes: [...stateKeys(), "Gamepads work too, with the standard layout; their Home button is the Analog button."],
    below: [codesSection],
    on: {
      onStateSaved: () => {
        if (!statesPanel.hidden) void renderStates();
      },
      onDrawing: (_, shown) => {
        precise.disabled = !shown;
        precise.title = shown ? preciseTitle : `${preciseTitle} Not available here: it needs WebGPU, or a spare processor core for drawing.`;
      },
      onDiscKept: disc.kept,
      onCodesRefused: (refused) => codesUi?.refused(refused),
    },
  });
  // In a room, what would break the members' sync is locked: anything once
  // others are in; changing discs and widescreen as soon as a room is open.
  page.onLock((inRoom, locked) => {
    reset.disabled = locked;
    statesButton.disabled = locked;
    if (inRoom && player?.widescreen) setWide(player.setWidescreen(false));
    wide.disabled = inRoom;
    // Codes change the game: the room's are the host's, as it started it.
    codesUi?.lock(inRoom);
    if (locked) statesPanel.hidden = true;
    if (discPicker) discPicker.disabled = inRoom;
  });
  const started = page.player;
  setResolution(started.scale);
  showToggle(precise, "Precise", started.precise);
  // In a room, everyone plays the game as it is.
  setWide(room ? started.setWidescreen(false) : started.widescreen);
  void api.game(id).then(
    async (g) => {
      // A guest without an account has no library to name the game from.
      if (!now.textContent) {
        now.textContent = shownTitle(g.title);
        document.title = `${shownTitle(g.title)} · Texel`;
      }
      if (player !== started) return;
      if (guest && room) {
        attach(room);
        // The host's codes, as everyone's; its cards come with its state.
        const set = room.game?.codes ?? null;
        showCodes(set);
        return started.start("ps1", biosId, g, [null, null], room.snapshot(), set);
      }
      // The game's codes: none enabled when it starts.
      await loadCodes(id);
      if (player !== started) return;
      const done = started.start("ps1", biosId, g, cards ?? g.lastCards);
      // A host's game is the room's: everyone follows (see the room's
      // `game` event), with the codes it enables meanwhile (before others
      // are in: then they are locked).
      if (room?.isHost && room.state === "open") room.load({ game: id, bios: biosId, codes: null });
      return done;
    },
    page.fail,
  );
}

/** The cartridges that fit the other end of a console's cable: the
 * library's, and those of this computer. */
async function linkable(platform: CartridgeConsole, first: Choice | null): Promise<Choice[]> {
  const family: CartridgeConsole[] = platform === "gb" || platform === "gbc" || platform === "n64" ? ["gb", "gbc"] : [platform];
  const own = (await Promise.all(family.map(localRoms))).flat().map((r) => ({ id: `local-${r.hash}`, title: `${shownTitle(r.title)} (this computer)` }));
  const listed = me ? (await Promise.all(family.map((c) => api.cartridges(c)))).flat().map((t) => ({ id: t.id, title: shownTitle(t.title) })) : [];
  return [...(first ? [first] : []), ...own, ...listed];
}

const cartridgeIdentity = (r: LocalRom): LocalIdentity => ({ console: r.console, title: r.title, serial: null, size: r.size, hash: r.hash, biosName: null });

/** The cheat codes each console takes. */
const CODES: Record<CartridgeConsole, { kinds: string; example: string }> = {
  gb: { kinds: "Game Genie and GameShark", example: "01099FC1 or 00A-17B-C49" },
  gbc: { kinds: "Game Genie and GameShark", example: "01099FC1 or 00A-17B-C49" },
  gba: { kinds: "GameShark, Action Replay and CodeBreaker", example: "7881A409 E2026E0C" },
  nes: { kinds: "Game Genie and Pro Action Replay", example: "SXIOPO or 00075A09" },
  snes: { kinds: "Game Genie and Pro Action Replay", example: "DD64-6DAD or 7E0DBE63" },
  n64: { kinds: "GameShark and Action Replay", example: "8033B21E 0008" },
};

/** A cartridge in the player: a library's, or (`local-…`) one from this
 * computer; `roomGame`: the room's, for a guest. */
function renderCartridge(id: string, platform: CartridgeConsole, roomGame = false) {
  stopPlayer();
  show(platform);
  const guest = roomGame && !!room && !room.isHost;
  const choices = gameBoyChoices();
  const { boot } = choices;
  const shades: Shades = platform === "gbc" ? (loadFlag(SUPER_KEY, false) ? "super" : "greens") : choices.shades;
  let now: Shades = shades;
  const reset = h("button.ghost", { hidden: guest, onclick: () => player?.reset() }, "Reset") as HTMLButtonElement;
  const colours = h("button.ghost", {
    title: "The first Game Boy's four shades: its own green screen, or greys. The Game Boy Color's colours and the Super Game Boy's are chosen before the game starts.",
    onclick: () => {
      now = now === "greys" ? "greens" : "greys";
      saveShades(now);
      player?.setLook(now);
      showColours();
    },
  });
  const showColours = () => (colours.textContent = now === "greys" ? "Colours: greys" : "Colours: greens");
  showColours();
  fourPads = false;
  const name = h("span.now");
  // (Not tied to a BIOS: a state of either Game Boy loads on the other.)
  const own = id.startsWith("local-") ? id.slice(6) : null;
  const states = own && !me ? localStateControls(own, () => "", guest, "cartridge") : stateControls(() => own ?? id, () => "", [], guest, "cartridge");
  states.panel.style.setProperty("--ratio", String(TRAITS[platform].ratio));
  const rewind = rewindButton();
  const inRoom = () => !!room && room.state === "open" && playerEpoch !== null;
  /** The consoles linked here (not the room's), by id: their cartridges
   * (empty: none). */
  const here = new Map<number, string>();
  let lastId = 0;
  /** Cartridges of this computer's, by the console's id: a visitor's saves
   * are kept with them. */
  const keptHere = new Map<number, string>();
  /** The ids of those linked now, from the second console on, and how many
   * can be. */
  let linked: number[] = [];
  let wireless = false;
  let most = 1;
  let twoPads = shades === "super" || TRAITS[platform].twoPads;
  const lock = () => {
    const busy = linked.length > 0 || inRoom();
    // (States of several consoles are not kept.)
    states.button.disabled = busy;
    if (busy) states.panel.hidden = true;
    rewind.disabled = inRoom();
    reset.title = inRoom() && linked.length > 0 ? "Restarts your console; those linked to it go on." : "";
    extras.printer.lock(busy);
    extras.codes.lock(inRoom());
    extras.gun.lock(inRoom());
    extras.pointers.lock(inRoom());
    extras.sun.lock(inRoom());
    extras.cards.lock(inRoom() && !room!.isHost);
    extras.paks.lock(inRoom(), platform === "n64" ? linked.length : 0);
  };
  const titleOf = (game: string) => {
    const t = titles.get(game) ?? games.find((g) => g.id === game)?.title;
    return t ? shownTitle(t) : null;
  };
  const showLink = () => {
    const bare = ", without a cartridge: choose the game's single-cartridge mode, and it is sent over the cable";
    /** Which one it is, once linked. */
    const nth = (id: number) => (linked.length > 1 && linked.includes(id) ? ` (player ${linked.indexOf(id) + 2})` : "");
    if (platform === "n64") {
      const r = inRoom() ? room! : null;
      const there = r ? (r.game?.links ?? []).map((l) => ({ id: l.id, game: l.local ? `local-${l.game}` : l.game, title: l.local?.title, by: l.by })) : [...here].map(([id, game]) => ({ id, game, title: undefined, by: 0 }));
      extras.link.show({
        text: r
          ? "A Game Boy cartridge of yours, with what you saved in it, in the Transfer Pak of the controller you play with."
          : "This game reads Game Boy cartridges: the first goes in player 1's controller, the next in player 2's… Some games only look for them as they start: restart the game once they are plugged in. What the game writes to them is kept as their saves.",
        consoles: there.map((l, k) => {
          const who = r ? (l.by === r.me ? "Yours" : `${r.members.get(l.by)?.name ?? "A player"}'s`) : `Player ${k + 1}'s`;
          return { id: l.id, text: `${who}: ${l.title ? shownTitle(l.title) : (titleOf(l.game) ?? "a cartridge")}.`, may: !r || l.by === r.me || r.isHost };
        }),
        more: r ? !there.some((l) => l.by === r.me) : there.length < most,
      });
    } else if (inRoom()) {
      const r = room!;
      const there = r.game?.links ?? [];
      const none = there.length === 0;
      const mine = there.some((l) => l.by === r.me);
      extras.link.show({
        text: !none
          ? "Each plays on their own console, which they see and hear."
          : r.isHost
            ? "A player of the room can link their console to yours, from their own page."
            : "Link your own console to the host's, with a cartridge of yours and what you saved in it: you then play on it.",
        consoles: there.map((l) => {
          const who = l.by === r.me ? "Your console" : `${r.members.get(l.by)?.name ?? "A player"}'s console`;
          const what = l.local?.title ? shownTitle(l.local.title) : titleOf(l.game);
          return { id: l.id, text: `${who}${nth(l.id)}${l.game ? (what ? `, with ${what}` : "") : bare}.`, may: l.by === r.me || r.isHost };
        }),
        more: !r.isHost && !mine && there.length < most,
      });
    } else
      extras.link.show({
        text: here.size
          ? "This console is played by player 1, each other one by the next player (see Players)."
          : `${most > 1 ? "Up to three other consoles" : "A second console"} beside this one, for several players here, or to trade with yourself. To play with someone elsewhere, open a room.`,
        consoles: [...here].map(([id, game], k) => ({ id, text: `Player ${k + 2}${game ? `: ${titleOf(game) ?? "a cartridge"}` : bare}.`, may: true })),
        more: here.size < most,
      });
    extras.link.isWireless(wireless, !inRoom() || room!.isHost);
    lock();
  };
  /** Another console with this cartridge (empty: none), `by` a member in a
   * room; `mine`: this player's, with what was saved in it. */
  const consoleWith = async (console: number, by: number, wanted: string, mine: boolean): Promise<OtherConsole> => {
    const none = { id: console, by, shades, rom: null, gameId: null, size: 0, mine, saveId: null, save: null, kept: false };
    if (!wanted) return { ...none, rom: new Uint8Array() };
    const hash = wanted.startsWith("local-") ? wanted.slice(6) : null;
    // The host's own game again: a guest with an account of their own has
    // another save of it. (Else the same save twice: kept once.)
    const another = () => inRoom() && !room!.isHost && !!me && ![...room!.members.values()].some((m) => m.id !== room!.me && m.registered && m.name === me!.name);
    const twice = [...here].some(([other, game]) => other < console && game === wanted);
    const kept = mine && !twice && (wanted !== id || another());
    if (!hash) {
      const d = await api.game(wanted);
      titles.set(wanted, d.title);
      const size = d.files[0]?.size;
      if (!size) throw new Error("This cartridge's file was not found.");
      return { ...none, gameId: wanted, size, saveId: kept ? wanted : null, kept };
    }
    const r = await local.get("roms", hash);
    if (!r) throw new Error("This cartridge is not on this computer: add its file on the Games page.");
    titles.set(wanted, r.title);
    if (kept && !me) keptHere.set(console, hash);
    return { ...none, rom: await romBytes(hash), size: r.size, saveId: kept && me ? hash : null, save: mine && !me ? r.save : null, kept };
  };
  const extras = accessories({
    game: own ?? id,
    cartridges: async () => {
      const g = name.textContent && platform !== "n64" ? { id, title: `${name.textContent} (the same game)` } : null;
      return linkable(platform, g);
    },
    link: (wanted) => {
      extras.link.say(null);
      if (!inRoom()) {
        const console = ++lastId;
        here.set(console, wanted);
        void consoleWith(console, 0, wanted, true).then(
          (c) => {
            // (Not unplugged meanwhile, nor in a room now.)
            if (!here.has(console)) return;
            player?.link(c);
            showLink();
          },
          (e: unknown) => {
            here.delete(console);
            showLink();
            extras.link.say(e instanceof Error ? e.message : String(e));
          },
        );
        showLink();
        return;
      }
      if (!wanted.startsWith("local-")) room!.link({ game: wanted, local: null });
      else void local.get("roms", wanted.slice(6)).then((r) => r && room?.link({ game: r.hash, local: cartridgeIdentity(r) }));
    },
    unlink: (console) => {
      if (inRoom()) return room!.unlink(console);
      here.delete(console);
      player?.unlink(console);
      showLink();
    },
    codes: CODES[platform],
    setLight: (light) => player?.setLight(light),
    plugGun: (on) => player?.plugGun(on),
    pointWith: (pointer) => player?.pointWith(pointer),
    setPak: (port, pak) => player?.setPak(port, pak),
    plugPrinter: (on) => player?.plugPrinter(on),
    setWireless: (on) => player?.setWireless(on),
    showCards: (name, file) => player?.showCards(name, file),
    seen: (view) => player?.setSeen(view),
    setCodes: (codes) => player?.setCodes({ codes, overclock: 100, ramMiB: 2, wide: false, noGteWidescreen: false }),
  });
  /** The room's linked consoles, on this member's machine: those given to
   * it. */
  const given = new Set<number>();
  let givenIn: Room | null = null;
  const takeLinks = () => {
    here.clear();
    if (givenIn !== room) given.clear();
    givenIn = room;
    const there = room?.game?.links ?? [];
    for (const id of given) {
      if (there.some((l) => l.id === id)) continue;
      given.delete(id);
      player?.unlink(id);
    }
    for (const l of there) {
      if (given.has(l.id)) continue;
      given.add(l.id);
      void consoleWith(l.id, l.by, l.local ? `local-${l.game}` : l.game, l.by === room?.me).then(
        (c) => {
          if (given.has(l.id)) player?.link(c);
          showLink();
        },
        (e: unknown) => extras.link.say(e instanceof Error ? e.message : String(e)),
      );
    }
    showLink();
  };
  const tilts = h("span", { hidden: true }, "The cartridge feels how the console is held: tilt it with a gamepad's left stick, or with W, A, S and D. ");
  const page = playerPage({
    platform,
    tab: null,
    now: name,
    guest,
    quit: guest && !me ? null : h("a.button.ghost", { href: guest ? gamesHash() : `#/game/${id}` }, "Quit"),
    actions: [...(guest ? [] : [rewind]), reset, states.button, extras.button],
    picture: [...(platform === "gb" && (shades === "greens" || shades === "greys") ? [colours] : []), smoothToggle()],
    panels: [states.panel, extras.panel],
    alone: () => !linked.length && !twoPads,
    on: {
      onStateSaved: () => {
        if (!states.panel.hidden) void states.render();
      },
      onSenses: (senses) => {
        extras.has(senses);
        fourPads = senses.includes("pads");
        renderBar();
        most = platform === "n64" ? 4 : senses.includes("four") ? 3 : 1;
        showLink();
        tilts.hidden = !senses.includes("tilt") && !senses.includes("gyro");
      },
      onCards: (name, error) => extras.cards.taken(name, error),
      onLinked: (ids, error, adapters, cards) => {
        extras.takesCards(cards);
        wireless = adapters;
        linked = ids;
        // (One that could not be linked, or those a room did away with.)
        if (error !== null || inRoom()) for (const id of here.keys()) if (!ids.includes(id)) here.delete(id);
        showLink();
        extras.link.say(error);
      },
      onPrint: (lines) => {
        extras.printer.print(lines);
        extras.panel.hidden = false;
      },
      onCodesRefused: (refused) => extras.codes.refused(refused),
      onLocalState: (slot, state, shot) =>
        local.put("states", { key: `${own}/${slot}`, disc: own!, slot, state, shot, bios: "", savedAt: Date.now() }),
      onCartridgeWritten: (data, of) => {
        const to = of ? keptHere.get(of) : own;
        if (to) void local.update("roms", to, (r) => ((r.save = data), (r.savedAt = Date.now())));
      },
    },
    notes: [
      tilts,
      guest
        ? "You play in the room's game: what it saves is the host's, unless you link a console of your own (Accessories)."
        : `What the game saves is kept in ${me ? "your account" : "this browser"}. F5 saves a state to slot 1, F9 loads it; hold ${platform === "n64" ? "Backspace (Select on a gamepad)" : platform === "gba" ? "L2 on a gamepad, or Rewind," : "Q"} to go back. ${
            platform === "n64"
              ? "Gamepads work too: A is the button below, B the left one, Z either trigger, and the C buttons the right stick (also the two other buttons, and the sticks pressed in)."
              : "Gamepads work too: A is the right button, B the one below."
          }`,
    ],
  });
  page.onLock(showLink);
  onRoomLink = takeLinks;
  const p = page.player;
  p.single = !twoPads;
  const begin = async () => {
    const r = own ? await local.get("roms", own) : null;
    if (own && !r) throw new Error("this game is no longer in this browser: add it again");
    const g = r ? { id: me ? r.hash : null, title: r.title, files: [] } : await api.game(id);
    const rom = r ? await romBytes(r.hash) : null;
    const chips = platform === "snes" ? { ...(await chipsKept()), ...chipPrograms() } : {};
    if (player !== p) return;
    name.textContent = shownTitle(g.title);
    document.title = `${shownTitle(g.title)} · Texel`;
    if (r) void local.update("roms", r.hash, (x) => (x.playedAt = Date.now()));
    // (A room's members all have the host's.)
    const advance = platform !== "gba" ? null : guest ? room?.game?.bios || null : loadFlag(ADVANCE_BOOT_KEY, false) ? bootRoms().gba : null;
    playing = { game: own ?? id, bios: advance ?? "", codes: null, local: r ? cartridgeIdentity(r) : null };
    const gameBoys = boot && !room ? bootRoms() : { gb: null, gbc: null };
    const start = { shades, boot: { ...gameBoys, gba: advance }, chips, rom, save: me ? null : (r?.save ?? null), name: r?.file ?? "" };
    if (guest && room) {
      attach(room);
      await p.startCartridge(platform, g, start, room.snapshot());
      if (room?.game?.links?.length) takeLinks();
      return;
    }
    await p.startCartridge(platform, g, start);
    // A host's game is the room's.
    if (room?.isHost && room.state === "open") room.load(playing);
  };
  void begin().catch((e: unknown) => page.fail(`Cannot load the game: ${e instanceof Error ? e.message : String(e)}`));
}

/** The room plays a cartridge each member supplies: this one's copy, in
 * this browser or added now. */
async function renderRoomRom(identity: LocalIdentity) {
  stopPlayer();
  const platform = identity.console;
  if (!isCartridgeConsole(platform)) return;
  if (await local.get("roms", identity.hash).catch(() => undefined)) {
    if (location.hash === "#/room") renderCartridge(`local-${identity.hash}`, platform, true);
    return;
  }
  const error = h("p.error", { hidden: true, role: "alert" });
  const add = () =>
    void addRoms().then(
      (roms) => {
        if (roms.some((r) => r.hash === identity.hash)) route();
        else if (roms.length) throw new Error("This is not the room's game, or another version of it: everyone needs the same file.");
      },
    ).catch((e: unknown) => {
      error.textContent = e instanceof Error ? e.message : String(e);
      error.hidden = false;
    });
  app.replaceChildren(
    header("join"),
    h(
      "main.join",
      {},
      h("h1", {}, identity.title ? shownTitle(identity.title) : "The room's game"),
      h("p.muted", {}, `The room plays a ${platformName(platform)} game from the players' own computers: add the same file to play along.`),
      h("button.primary", { onclick: add }, "Add the game's file…"),
      error,
    ),
  );
}

/** A console: a BIOS to its menu (with a game's memory cards, `cardsId`,
 * or blank ones), or for the PlayStation 2 with a game's disc; `roomGame`:
 * the room's, for a guest (a host's game becomes the room's, as on the
 * PlayStation's page). */
function renderConsole(biosId: string, game?: Game, cards: Slots | null = null, roomGame = false) {
  stopPlayer();
  const bios = [...biosList, ...ps2BiosList].find((b) => b.id === biosId);
  const played = game?.console ?? bios?.console ?? "ps2";
  const platform: DiscConsole = isDiscConsole(played) ? played : "ps2";
  show(platform);
  const consoleName = platform === "ps1" ? "PlayStation" : "PlayStation 2";
  document.title = `${game ? shownTitle(game.title) : consoleName} · Texel`;
  const guest = roomGame && !!room && !room.isHost;
  const disc = game ? discToggle() : null;
  // Save states, for games (they are kept per disc).
  const states = game ? stateControls(() => game.id, () => biosId, ps2BiosList, guest) : null;
  // SingStar: its microphones, one a player.
  const mics = game && isSingStar(game) ? microphonePanel() : null;
  // A game is what a room can play: opening one while it runs makes it
  // the room's.
  playing = game ? { game: game.id, bios: biosId } : null;
  // A guest stays in the room (out of its game); a guest without an
  // account has nowhere else to go.
  const quit =
    guest && !me ? null : h("a.button.ghost", { href: guest ? `#/games/${platform}` : game ? `#/game/${game.id}` : `#/bios/${platform}` }, "Quit");
  const page = playerPage({
    platform,
    tab: null,
    now: h("span.now", {}, game ? shownTitle(game.title) : bios ? biosName(bios) : consoleName),
    guest,
    quit,
    actions: [...(states ? [states.button] : []), ...(mics ? [mics.button] : [])],
    picture: disc ? [disc.button] : [],
    panels: [
      ...(states ? [states.panel] : []),
      ...(mics ? [mics.panel] : []),
      ...(game ? [] : [consoleCards(platform, biosId, cards ?? [null, null])]),
    ],
    notes:
      platform === "ps2"
        ? [
            "Some PlayStation 2 games are slow on a modest computer, and a few do not run yet. ",
            ...(game ? stateKeys() : []),
            "Gamepads work too, with the standard layout: their sticks are the DualShock 2's, pressed in for L3 and R3, " +
              "and their Home button is the Analog button. Buttons read as fully pressed (games asking how hard get 255).",
          ]
        : [
            "Without a disc, the PlayStation starts to its menu: its memory card manager and CD player. " +
              "Gamepads work too, with the standard layout.",
          ],
    on: {
      onStateSaved: () => {
        if (states && !states.panel.hidden) void states.render();
      },
      onDiscKept: (kept) => disc?.kept(kept),
    },
  });
  page.onLock((_, locked) => {
    if (!states) return;
    states.button.disabled = locked;
    if (locked) states.panel.hidden = true;
  });
  const p = page.player;
  if (!game) {
    void p.start(platform, biosId, null, cards ?? [null, null]);
    return;
  }
  mics?.attach(p);
  void api.game(game.id).then(
    (detail) => {
      if (player !== p) return;
      if (guest && room) {
        // The host's game: its cards come with its state.
        attach(room);
        return p.start(platform, biosId, detail, [null, null], room.snapshot());
      }
      const done = p.start(platform, biosId, detail, cards ?? detail.lastCards);
      // A host's game is the room's: everyone follows (see the room's
      // `game` event).
      if (room?.isHost && room.state === "open") room.load({ game: game.id, bios: biosId, codes: null });
      return done;
    },
    (e: unknown) => page.fail(`Cannot load the game: ${String(e)}`),
  );
}

/** SingStar's microphones: a button, and a panel choosing the device of
 * each player (the first sings on the left, the second on the right; in a
 * room, each member's own go to the controllers they hold). */
function microphonePanel() {
  const panel = h("div.mic-panel", { hidden: true });
  let player: Player | null = null;
  const button = h(
    "button.ghost",
    {
      title: "SingStar's microphones: which of this computer's microphones each player sings into.",
      onclick: () => {
        panel.hidden = !panel.hidden;
        if (!panel.hidden) void render();
      },
    },
    "Microphones",
  ) as HTMLButtonElement;
  const render = async () => {
    const devices = await microphoneDevices();
    const chosen = chosenMicrophones();
    const pick = (k: 0 | 1) => {
      const options = [
        ...(k === 1 ? [h("option", { value: "none", selected: chosen[1] === null }, "None")] : []),
        h("option", { value: "", selected: chosen[k] === "" }, "The browser's default"),
        ...devices.map((d, i) => h("option", { value: d.deviceId, selected: chosen[k] === d.deviceId }, d.label || `Microphone ${i + 1}`)),
      ];
      return h(
        "select",
        {
          "aria-label": `Player ${k + 1}'s microphone`,
          onchange: (e: Event) => {
            const v = (e.target as HTMLSelectElement).value;
            const next: MicrophoneChoice = [...chosenMicrophones()];
            next[k] = v === "none" ? null : v;
            void player?.setMicrophones(next).then(render);
          },
        },
        ...options,
      );
    };
    const open = player?.microphonesOpen ?? [null, null];
    const line = (k: 0 | 1) =>
      h("label.mic-line", {}, h("span", {}, `Player ${k + 1}`), pick(k), h("span.muted", {}, open[k] ? "recording" : "not recording"));
    panel.replaceChildren(
      line(0),
      line(1),
      h(
        "p.muted",
        {},
        "With one microphone, it sings for both players (SingStar's own USB adapter, seen as one stereo microphone, keeps its two apart). " +
          "Use headphones: the microphones are not filtered, and would hear the song. " +
          (devices.some((d) => d.label) ? "" : "The microphones' names show once the browser was allowed to use one."),
      ),
    );
  };
  return {
    button,
    panel,
    attach: (p: Player) => (player = p),
  };
}

/** A disc from the player's computer, about to be played (its files are
 * open only in this page: a reload chooses them again). */
let pendingLocal: { disc: LocalDisc; files: DiscFiles; roomGame: boolean; bios?: BiosChoice } | null = null;

/** Plays a disc from the player's computer, at its own address. */
function playLocal(disc: LocalDisc, files: DiscFiles, roomGame = false, bios?: BiosChoice) {
  pendingLocal = { disc, files, roomGame, bios };
  go(`#/local-play/${disc.hash}`);
}

/** The address of a disc from the player's computer: its player when its
 * files are open, else its console's discs (to choose them again). */
function renderLocalPlay(hash: string) {
  const p = pendingLocal;
  if (p && p.disc.hash === hash) {
    void renderLocalPlayer(p.disc, p.files, p.roomGame, p.bios);
    return;
  }
  // Its files are chosen again from its page.
  void local.get("discs", hash).then(
    (d) => (location.hash = d ? `#/game/local-${hash}` : gamesHash()),
    () => (location.hash = gamesHash()),
  );
}

/** A local disc's identity, for a room. */
function identityOf(disc: LocalDisc, biosName: string | null): LocalIdentity {
  return { console: disc.console, title: disc.title, serial: disc.serial, size: disc.size, hash: disc.hash, biosName };
}

/** A BIOS choice's start: the server's id, or the player's own bytes. */
async function biosStart(choice: BiosChoice): Promise<{ biosId: string; bytes: Uint8Array | null; name: string | null }> {
  if (choice.startsWith("server:")) return { biosId: choice.slice(7), bytes: null, name: null };
  const hash = choice.slice(6);
  const own = await local.get("bioses", hash);
  if (!own) throw new Error("This BIOS file is no longer in this browser: choose another.");
  return { biosId: choice, bytes: own.bytes, name: own.name };
}

/** The room's BIOS (`bios`: a server id, or `local:<hash>`) as a choice. */
const roomBiosChoice = (bios: string): BiosChoice => (bios.startsWith("local:") ? bios : `server:${bios}`);

/** Save states of a local disc, kept in this browser: four slots, as the
 * library's games have. */
function localStateControls(hash: string, biosOf: () => BiosChoice, hidden = false, per = "disc") {
  const panel = h(per === "cartridge" ? "div.states-panel.handheld" : "div.states-panel", { hidden: true });
  const urls: string[] = [];
  const render = async () => {
    urls.splice(0).forEach((u) => URL.revokeObjectURL(u));
    const saved = await local.statesOf(hash).catch(() => []);
    const slots = [1, 2, 3, 4].map((slot) => {
      const s = saved.find((x) => x.slot === slot);
      const otherBios = s && s.bios !== biosOf();
      let shot: HTMLElement = h("div.state-shot.empty", {}, s ? "" : "Empty");
      if (s?.shot) {
        const url = URL.createObjectURL(s.shot);
        urls.push(url);
        shot = h("img.state-shot", { src: url, alt: "" });
      }
      return h(
        "div.state-slot",
        {},
        shot,
        h("div.state-meta", {}, h("strong", {}, `Slot ${slot}`), h("span.muted.small", {}, s ? formatDateTime(new Date(s.savedAt)) : "")),
        otherBios ? h("span.small.state-bios", {}, "Saved with another BIOS") : null,
        h(
          "div.state-actions",
          {},
          h("button.ghost", { onclick: () => player?.saveState(slot) }, "Save"),
          h(
            "button.ghost",
            {
              disabled: !s || otherBios,
              title: otherBios ? "Saved with another BIOS: start the game with it to load this state." : undefined,
              onclick: () => s && player?.loadState(slot, s.state),
            },
            "Load",
          ),
        ),
      );
    });
    panel.replaceChildren(...slots, h("p.muted.small.states-help", {}, "F5 saves to slot 1, F9 loads it. States are kept in this browser."));
  };
  const button = h(
    "button.ghost",
    {
      hidden,
      onclick: () => {
        panel.hidden = !panel.hidden;
        if (!panel.hidden) void render();
      },
    },
    "States",
  ) as HTMLButtonElement;
  const quickKeys = (e: KeyboardEvent) => {
    if ((e.code === "F5" || e.code === "F9") && !button.disabled) {
      e.preventDefault();
      if (e.code === "F5") player?.saveState(1);
      else void local.get("states", `${hash}/1`).then((s) => s && s.bios === biosOf() && player?.loadState(1, s.state));
    }
  };
  window.addEventListener("keydown", quickKeys);
  window.addEventListener("hashchange", () => window.removeEventListener("keydown", quickKeys), { once: true });
  return { panel, button, render };
}

/** The player of a disc from the player's computer; `roomGame`: the
 * room's, for a guest (its BIOS then the room's, `bios`). A host's game
 * becomes the room's, as the library's do. */
async function renderLocalPlayer(disc: LocalDisc, files: DiscFiles, roomGame: boolean, roomBios?: BiosChoice) {
  stopPlayer();
  // LibCrypt's data: chosen with the disc, else Redump's, kept with it.
  files.sbi ??= disc.sbi ?? null;
  const platform = disc.console;
  show(platform);
  document.title = `${shownTitle(disc.title)} · Texel`;
  const guest = roomGame && !!room && !room.isHost;
  const choice = roomBios ?? (await biosFor({ libraryBios: libraryBiosOf }, disc));
  if (!choice) {
    location.hash = `#/game/local-${disc.hash}`;
    return;
  }
  // A user's memory cards and states are on the server (a guest's: the
  // host's, none kept).
  const saveId = me && !guest ? localSaveId(disc) : null;
  const states = saveId
    ? stateControls(() => saveId, () => serverBios(choice), libraryBiosOf(platform), guest)
    : localStateControls(disc.hash, () => choice, guest);
  const mics = platform === "ps2" && isSingStar({ title: disc.title }) ? microphonePanel() : null;
  // Cheat and patch codes, by the disc's serial and build (the server's
  // codes, as a library game's); a guest plays with the host's.
  let codesUi: ReturnType<typeof codesPanel> | null = null;
  const codesSlot = h("div");
  const codesSection = h("details.codes", { hidden: true }, h("summary", {}, "Cheats and patches"), codesSlot);
  const codesButton = h(
    "button.ghost",
    {
      hidden: true,
      title: "Cheats and patches (draw distance, 60 fps, widescreen...) for this game, under the controls.",
      onclick: () => {
        codesSection.open = true;
        codesSection.scrollIntoView({ behavior: "smooth", block: "start" });
      },
    },
    "Codes",
  ) as HTMLButtonElement;
  if (!guest && disc.serial && platform === "ps1") {
    void api.catalogCodes(platform, disc.serial, disc.build).then(
      (codes) => {
        if (!(codes.patches.length || codes.cheats.length) || player === null) return;
        codesUi = codesPanel(codes, (set) => {
          player?.setCodes(set);
          if (playing) playing.codes = set;
        });
        codesSlot.replaceChildren(codesUi.panel);
        codesButton.hidden = false;
        codesSection.hidden = false;
        page.lock();
      },
      () => undefined,
    );
  }
  const quit = h("a.button.ghost", { href: guest ? "#/room" : `#/game/local-${disc.hash}` }, "Quit");
  let cardIds: [string | null, string | null] = [null, null];
  const page = playerPage({
    platform,
    tab: "games",
    now: h("span.now", {}, shownTitle(disc.title)),
    guest,
    quit,
    actions: [states.button, codesButton, ...(mics ? [mics.button] : [])],
    panels: [states.panel, ...(mics ? [mics.panel] : [])],
    notes: [
      saveId
        ? "This disc is read from your computer as the game runs; its memory cards and save states are kept by the server. "
        : "This disc is read from your computer as the game runs; its memory cards and save states stay in this browser. ",
      ...stateKeys(),
      "Gamepads work too, with the standard layout.",
    ],
    below: [codesSection],
    on: {
      onStateSaved: () => {
        if (!states.panel.hidden) void states.render();
      },
      onCodesRefused: (refused) => codesUi?.refused(refused),
      onLocalState: (slot, state, shot) =>
        local.put("states", { key: `${disc.hash}/${slot}`, disc: disc.hash, slot, state, shot, bios: choice, savedAt: Date.now() }),
      onCardWritten: (slot, data) => {
        const id = cardIds[slot];
        if (id) void local.update("cards", id, (c) => ((c.bytes = data), (c.updatedAt = Date.now())));
      },
    },
  });
  page.onLock((inRoom, locked) => {
    states.button.disabled = locked;
    if (locked) states.panel.hidden = true;
    // Codes change the game: the room's are the host's, as it started it.
    codesUi?.lock(inRoom);
  });
  const p = page.player;
  mics?.attach(p);
  // The memory cards: a user's on the server, as last chosen on the disc's
  // page; a visitor's in this browser, the disc's own choice (guests get
  // the host's).
  const serverCards: Slots | null = saveId ? ((await api.lastUsed(saveId).catch(() => null))?.lastCards ?? [null, null]) : null;
  if (!guest && !saveId) cardIds = cardsOf(disc, await local.all("cards").catch(() => []));
  const cards = await Promise.all(cardIds.map((id) => (id ? local.get("cards", id).catch(() => undefined) : Promise.resolve(undefined))));
  try {
    const bios = await biosStart(choice);
    if (player !== p) return;
    const identity = identityOf(disc, bios.name);
    playing = { game: disc.hash, bios: bios.biosId, codes: null, local: identity };
    void local.update("discs", disc.hash, (d) => ((d.playedAt = Date.now()), (d.bios = roomGame ? d.bios : choice)));
    const start = {
      bios: bios.bytes,
      cards: cards.map((c) => c?.bytes ?? null) as [Uint8Array | null, Uint8Array | null],
      kept: cards.map((c) => !!c) as [boolean, boolean],
    };
    if (guest && room) {
      attach(room);
      const set = room.game?.codes ?? null;
      await p.startLocal(platform, bios.biosId, files, start, disc.title, room.snapshot(), set);
      return;
    }
    await p.startLocal(platform, bios.biosId, files, start, disc.title, null, null, saveId ? { gameId: saveId, cards: serverCards! } : null);
    // A host's game is the room's: everyone chooses their copy.
    if (room?.isHost && room.state === "open") room.load(playing);
  } catch (e) {
    page.fail(e);
  }
}

/** The library's BIOSes of a console (users'; none for visitors). */
const libraryBiosOf = (c: DiscConsole): Bios[] => (c === "ps1" ? biosList : ps2BiosList);

/** The room plays a disc each member supplies: this member's copy, from
 * this browser's discs or chosen now, and the BIOS. */
function renderRoomLocal(game: RoomGame & { local: LocalIdentity }) {
  stopPlayer();
  const id = game.local;
  const { console: platform } = id;
  if (!isDiscConsole(platform)) return;
  const error = h("p.error", { hidden: true, role: "alert" });
  const fail = (e: unknown) => {
    error.textContent = e instanceof Error ? e.message : String(e);
    error.hidden = false;
  };
  const choice = roomBiosChoice(game.bios);
  const actions = h("div.local-actions");
  const busy = h("span.muted.small", { hidden: true });
  const progress = progressLine(busy);
  const start = async (files: DiscFiles, known?: LocalDisc) => {
    // Kept for next time (and its handles, to open it again).
    const disc: LocalDisc = known
      ? { ...known, handles: files.handles ?? known.handles }
      : { ...(await describe(files)), title: id.title ?? "The room's disc" };
    await local.put("discs", disc).catch(() => undefined);
    playLocal(disc, files, true, choice);
  };
  const ready = async () => {
    // The BIOS first: the room's server one, or the members' own file.
    if (choice.startsWith("local:") && !(await local.get("bioses", choice.slice(6)).catch(() => undefined))) {
      const own = await addBios(platform);
      if (!own) return false;
      if (`local:${own.hash}` !== choice) {
        throw new Error(`This BIOS is not the room's${id.biosName ? ` (${id.biosName})` : ""}: everyone needs the same file.`);
      }
    }
    return true;
  };
  void local.get("discs", id.hash).then(
    (known) => {
      const mine = h(
        "button.primary",
        {
          onclick: () => {
            error.hidden = true;
            void (async () => {
              if (!(await ready())) return;
              const files = known ? await reopen(known, progress) : await chooseFor(id, progress);
              busy.hidden = true;
              if (files) await start(files, known);
            })().catch((e: unknown) => {
              busy.hidden = true;
              fail(e);
            });
          },
        },
        known ? "Play with your copy" : "Choose your copy…",
      );
      actions.replaceChildren(mine, busy);
    },
    () => undefined,
  );
  const biosLine = choice.startsWith("local:")
    ? `Each player's own BIOS file${id.biosName ? ` (${id.biosName})` : ""}: the same file for everyone.`
    : "The BIOS comes from the server.";
  app.replaceChildren(
    header("join"),
    h(
      "main.join",
      {},
      h("h1", {}, id.title ? shownTitle(id.title) : "The room's disc"),
      id.serial ? coverImage(platform, id.serial) : null,
      h(
        "p.muted",
        {},
        `The room plays a ${id.console === "ps2" ? "PlayStation 2" : "PlayStation"} disc from the players' own computers: `,
        "everyone needs the same copy (the same tracks: CUE/BIN, ISO, or a CHD, PBP or zip of them). ",
        [id.serial, sizeText(id.size)].filter(Boolean).join(" · "),
        ".",
      ),
      h("p.muted.small", {}, biosLine),
      actions,
      error,
    ),
  );
}

/** The memory cards a console started without a disc gets: the user's
 * (its menu then manages their saves), or blank ones, not kept. Changing
 * restarts the console. */
function consoleCards(platform: DiscConsole, biosId: string, cards: Slots): HTMLElement {
  const slots = cardSlots(platform, cards, null, () => {
    void slots.value().then((s) => (location.hash = `#/console/${biosId}/${slotsParam(s)}`));
  });
  return h("div.console-cards", {}, slots.element);
}

/** Visitors may play without an account (the server's setting): asked
 * once a page load. */
let visitorsAllowed = false;
let configAsked: Promise<void> | null = null;

async function load() {
  configAsked ??= api.authConfig().then(
    (c) => void (visitorsAllowed = c.visitors),
    () => void (configAsked = null),
  );
  await configAsked;
  me = await api.me();
  if (me) applyTheme(themeOf(me));
  if (!me) {
    // Only signed-in users see the library.
    [biosList, ps2BiosList, listedBios, games, firmwareList, cartridgeCounts] = [[], [], [], [], [], []];
    cartridgeLists.clear();
    return;
  }
  let all: Bios[];
  [all, games, firmwareList, cartridgeCounts] = await Promise.all([api.bios(), api.games(), api.firmware(), api.cartridgeCounts()]);
  biosList = all.filter((b) => b.console === "ps1");
  ps2BiosList = all.filter((b) => b.console === "ps2");
  listedBios = all.filter((b) => !isDiscConsole(b.console));
}

/** Pages open without an account: signing in, registering, joining a room
 * (a room's code grants its game). */
const PUBLIC = new Set(["signin", "join", "room"]);
/** Pages open to visitors when they are allowed: the games, BIOS and
 * memory cards pages (their own discs, files and cards), and the player. */
const VISITORS = new Set(["games", "game", "bios", "saves", "cards", "local", "local-play"]);

function route() {
  const [, view, id, extra, more] = location.hash.split("/");
  // The player names its game.
  document.title = "Texel";
  // An invitation's link: /register?token=…
  if (location.pathname === "/register") {
    stopPlayer();
    renderRegister(shell, new URLSearchParams(location.search).get("token") ?? "");
    return;
  }
  if (!me && !PUBLIC.has(view ?? "") && !(visitorsAllowed && (VISITORS.has(view ?? "") || (view === "play" && id?.startsWith("local-"))))) {
    stopPlayer();
    renderSignIn(shell);
    return;
  }
  if (view === "signin") {
    stopPlayer();
    if (me) location.hash = gamesHash();
    else renderSignIn(shell, id ? decodeURIComponent(id) : undefined);
    return;
  }
  if (view === "link") {
    stopPlayer();
    renderLink(shell, location.hash.split("/").slice(2));
    return;
  }
  // "Memory cards", before cartridges' saves joined them.
  if (view === "cards") {
    location.replace(`#/${["saves", ...location.hash.split("/").slice(2)].join("/")}`);
    return;
  }
  if (view === "saves") {
    stopPlayer();
    show(parseConsole(id));
    // Another user's (administrators): #/saves/<console>/<user id>.
    const owner = extra && /^\d+$/.test(extra) ? Number(extra) : undefined;
    renderSaves(shell, shownConsole, owner);
  } else if (view === "admin") {
    stopPlayer();
    void renderAdmin(shell, parseAdminTab(id));
  } else if (view === "account") {
    stopPlayer();
    renderAccount(shell);
  } else if (view === "game" && id) void renderGame(id);
  else if (view === "play" && id && isPlatform(extra) && isCartridgeConsole(extra)) renderCartridge(id, extra);
  // (Of a console without an emulator: nothing to play.)
  else if (view === "play" && id && games.some((g) => g.id === id && !isDiscConsole(g.console))) void renderGame(id);
  else if (view === "play" && id) renderPlayer(id, extra ?? defaultBios()?.id ?? "", false, parseSlots(more));
  else if (view === "console" && id) renderConsole(id, undefined, parseSlots(extra));
  else if (view === "bios") renderBios(parsePlatform(id));
  else if (view === "games" && id === "yaroze" && gamesOf("yaroze").length) renderYaroze();
  else if (view === "games") renderGames(parsePlatform(id), KINDS.find((k) => k.kind === extra)?.kind);
  else if (view === "join") renderJoin(id);
  // "Your discs", before its discs joined the Games page.
  else if (view === "local") location.replace(`#/games/${parseConsole(id)}`);
  else if (view === "local-play" && id) renderLocalPlay(id);
  else if (view === "room") renderRoom();
  else renderGames();
  window.scrollTo(0, 0);
}

window.addEventListener("hashchange", () => {
  // The pictures the page left was still waiting for (a long list's covers)
  // would be fetched first: the next page's requests go before them.
  for (const img of app.querySelectorAll("img")) if (!img.complete) img.removeAttribute("src");
  // Metadata may have arrived since: refresh the lists on navigation.
  void load().then(route, route);
});
load().then(route, (e: unknown) => app.replaceChildren(header(null), h("p.error", {}, `Cannot reach the server: ${String(e)}`)));
