// Typed client of the server API.

import type { Theme } from "./theme";

/** A console with discs, memory cards and a BIOS. */
export type DiscConsole = "ps1" | "ps2";
/** A console Texel emulates. */
export type Console = DiscConsole | CartridgeConsole;
/** One whose games are cartridges. */
export type CartridgeConsole = "gb" | "gbc" | "gba" | "nes" | "snes" | "n64";
/** The console a game or a BIOS belongs to: emulated, or listed only. */
export type Platform = Console | "psp" | "gamecube" | "saturn" | "dreamcast" | Cartridges;
/** A console of cartridges: they are listed by title, apart from the discs. */
export type Cartridges = "nes" | "gb" | "snes" | "n64" | "gbc" | "gba" | "sg1000" | "mastersystem" | "megadrive";
/** What was sold; prototypes and demos; homebrew and pirated games. */
export type CartridgeKind = "release" | "prototype" | "homebrew";

/** Firmware other than BIOSes: listed, never booted. */
export interface Firmware {
  id: string;
  console: Platform;
  kind: "dvd" | "arcade" | "mechacon" | "gamecube-drive";
  file: string;
  sha1: string;
  /** e.g. "1.10U" (a DVD player's, with its region letter), "1.00", "5.04". */
  version: string;
  date: string | null;
  /** Redump's description, when the image is a known-good dump. */
  model: string | null;
  /** A known-good dump; null until Redump's DAT is downloaded. */
  verified: boolean | null;
}

export interface Bios {
  id: string;
  console: Platform;
  file: string;
  sha1: string;
  version: string | null;
  date: string | null;
  /** "any": region-free (the PSP's PS1 emulator). The next two are PS2 only.
   * "NTSC": the GameCube's American and Japanese one; "Overseas": the
   * Saturn's American and European one. */
  region: "NTSC-U" | "PAL" | "NTSC-J" | "any" | "unknown" | "NTSC-Asia" | "NTSC-China" | "NTSC" | "Overseas";
  /** Redump's description, when the image is a known-good dump. */
  model: string | null;
  /** A known-good dump; null until Redump's DAT is downloaded. */
  verified: boolean | null;
  /** Who lists it as good: Redump, or libretro or MAME for BIOSes Redump does not cover. */
  verifiedBy: "Redump" | "libretro" | "MAME" | "No-Intro" | null;
  /** What a non-console BIOS comes from, e.g. "PSP firmware 6.60", "OpenBIOS", "OpenPS2BIOS". */
  variant: string | null;
  /** For OpenBIOS (OpenPS2BIOS): the PCSX-Redux (OpenPS2BIOS) commit it was built from, when known. */
  commit: string | null;
}

export interface Game {
  id: string;
  console: Platform;
  path: string;
  serial: string | null;
  name: string | null;
  title: string;
  tags: string[];
  /** true: matches Redump; false: hashed but unknown; null: not checked yet. */
  verified: boolean | null;
  error: string | null;
  /** Disc number of a multi-disc game. */
  disc: number | null;
  /** Every disc of a multi-disc game in the library, this one included;
   * empty otherwise. */
  discs: { id: string; number: number }[];
  /** The numbers of its other discs Redump lists, not in the library. */
  missingDiscs: number[];
  /** In the library's directory of Net Yaroze games: listed apart. */
  netYaroze: boolean;
  /** Who made a Net Yaroze game, when its file's name says. */
  author: string | null;
  /** Its image keeps the disc's content, not its bytes (RVZ): not verified. */
  converted: boolean;
}

export interface Details {
  summary: string | null;
  summarySource: "Wikipedia" | "IGDB" | null;
  /** e.g. "1997 sim racing video game". */
  tagline: string | null;
  genres: string[];
  developers: string[];
  publishers: string[];
  modes: string[];
  /** YYYY-MM-DD, YYYY-MM or YYYY. */
  releaseDate: string | null;
  /** Out of 100. */
  rating: number | null;
  wikipediaUrl: string | null;
  igdbUrl: string | null;
}

export interface GameListItem extends Game {
  details: Details | null;
  size: number;
}

/** A cartridge game's title, as the version shown for all of them. */
export interface CartridgeTitle extends GameListItem {
  kind: CartridgeKind;
  /** How many versions the library has, and all of their regions. */
  versions: number;
  regions: string[];
}

export interface CartridgeCounts extends Record<CartridgeKind, number> {
  console: Cartridges;
  /** Another one when the list changed. */
  version: string;
}

export interface FileCheck {
  name: string;
  size: number;
  /** Changes with the file (its blocks are kept under it). */
  version: string;
  sha1: string | null;
  redumpName: string | null;
  redumpSha1: string | null;
  /** A cartridge's CRC-32. */
  crc: string | null;
  matches: boolean | null;
}

export interface GameDetail extends Game {
  volumeId: string | null;
  cue: string | null;
  files: FileCheck[];
  redumpTracks: number | null;
  details: Details | null;
  /** The BIOS the game was last started with, or its save states use. */
  lastBios: string | null;
  /** The memory cards the game was last played with (ids), in its slots. */
  lastCards: [number | null, number | null];
  /** When the game last saved in its cartridge (Unix seconds). */
  savedAt: number | null;
  /** The disc has an SBI file: the subchannel data of its LibCrypt protection. */
  sbi: boolean;
  /** Other pages about the game, from its YAML file: name → URL. */
  links: Record<string, string>;
  /** Why the game's YAML file was not used, when it is wrong. */
  overridesError: string | null;
  /** A cartridge's versions, itself included; none for discs. */
  versions: { id: string; tags: string[]; verified: boolean | null }[];
  /** Its details are still being looked up. */
  detailsPending: boolean;
  /** Wikipedia refused the last search. */
  detailsRefused: boolean;
}

/** A request the server refused: its status, and its message. */
export class ApiError extends Error {
  constructor(
    readonly status: number,
    message: string,
  ) {
    super(message);
  }
}

async function check(resp: Response): Promise<Response> {
  if (!resp.ok) throw new ApiError(resp.status, (await resp.text()) || `HTTP ${resp.status}`);
  return resp;
}

async function json<T>(url: string): Promise<T> {
  return (await (await check(await fetch(url))).json()) as T;
}

/** Sends JSON (or nothing); the answer, as JSON when there is one. */
async function send<T = void>(method: string, url: string, body?: unknown): Promise<T> {
  const resp = await check(
    await fetch(url, {
      method,
      headers: body === undefined ? {} : { "content-type": "application/json" },
      body: body === undefined ? undefined : JSON.stringify(body),
    }),
  );
  const text = await resp.text();
  return (text ? JSON.parse(text) : undefined) as T;
}

export type Role = "admin" | "guest";

export interface User {
  id: number;
  name: string;
  role: Role;
  /** Invited users': what they sign in with. */
  email: string | null;
  /** Signed in with OpenID Connect: name and password are the provider's. */
  oidc: boolean;
  /** Their picture (from the provider), served by Texel; else initials. */
  avatar: string | null;
  /** The app's theme they chose (see theme.ts). */
  theme: Theme;
}

export interface AuthConfig {
  /** The OpenID Connect provider's name, when sign-in with it is offered. */
  oidc: string | null;
  /** Visitors may play without an account (discs from their computer). */
  visitors: boolean;
}

/** What Redump calls a disc of this serial. */
export interface CatalogEntry {
  name: string;
  title: string;
  tags: string[];
}

export interface Invite {
  kind: "invite" | "reset";
  note: string;
  /** A reset's account. */
  email: string | null;
}

export interface UserRow {
  id: number;
  name: string;
  role: Role;
  kind: "oidc" | "password";
  email: string | null;
  avatar: string | null;
  createdAt: number;
  lastSeenAt: number | null;
  /** Their memory cards, per console. */
  cardsPs1: number;
  cardsPs2: number;
  /** Cartridges with a save of theirs. */
  cartridgeSaves: number;
}

/** A cartridge's save, as the Saves page lists it. */
export interface CartridgeSave {
  /** `rom-<crc>-<size>`: a game's id for the save's routes. */
  key: string;
  /** Null: a cartridge nobody lists. */
  console: Platform | null;
  title: string | null;
  tags: string[];
  /** The library's game, if it is there. */
  game: string | null;
  size: number;
  /** Unix seconds. */
  savedAt: number;
}

/** What a user did (the server's activity.rs), for administrators. */
export interface ActivityEntry {
  id: number;
  /** Unix milliseconds. */
  at: number;
  userId: number;
  user: string;
  kind:
    | "signed-in"
    | "played"
    | "opened-room"
    | "joined-room"
    | "card-created"
    | "card-renamed"
    | "card-deleted"
    | "card-replaced"
    | "save-deleted"
    | "cartridge-replaced"
    | "cartridge-deleted"
    | "save-copied"
    | "save-moved";
  gameId: string | null;
  /** A game's title, a card's name: as named then. */
  subject: string | null;
  detail: string | null;
  /** Whose card it was, when an administrator changed someone else's. */
  owner: string | null;
}

/** A game a user played: how often, and when last. */
export interface PlayedGame {
  userId: number;
  user: string;
  gameId: string;
  title: string | null;
  times: number;
  /** Unix milliseconds. */
  last: number;
}

/** The administrators' settings (see the server's settings.rs). */
export interface Settings {
  /** Visitors play without an account: discs from their computer, cards
   * and states in their browser, rooms of such discs. (Netplay's rollback
   * and datagrams are each room's, its host's choice.) */
  visitors: boolean;
  /** Visitors' rooms offer direct connections (WebRTC), and visitors get
   * TURN logins: the relay's bandwidth is the server's owner's. */
  visitorsDirect: boolean;
  /** How games and rooms run is recorded (the server's diagnostics.rs). */
  diagnostics: boolean;
  /** Assistants read the library and the diagnostics over MCP, with an
   * access token (the server's mcp.rs). */
  assistants: boolean;
}

/** An access token, for administrators: never the token itself. */
export interface AccessToken {
  id: number;
  name: string;
  /** Unix seconds, as below. */
  createdAt: number;
  createdBy: string;
  expiresAt: number;
  usedAt: number | null;
}

/** A directory of the library the server's last scan could not open. */
export interface UnopenedFolder {
  console: Platform;
  /** Of games, not of BIOSes. */
  games: boolean;
  dir: string;
  /** Not there; else there, and not readable. */
  missing: boolean;
}

/** A recorded room, game or connection test, for administrators. */
export interface DiagSession {
  id: string;
  /** Unix milliseconds: its start, its last event. */
  started: number;
  ended: number | null;
  kind: "room" | "game" | "test";
  room: string | null;
  /** The game's title. */
  subject: string | null;
  players: string[];
  /** Failures, errors and reports; the reports among them. */
  problems: number;
  reports: number;
}

export interface DiagEvent {
  at: number;
  member: number | null;
  kind: string;
  data: Record<string, unknown> | null;
}

/** All that was recorded of one. */
export interface DiagDetail {
  id: string;
  started: number;
  kind: DiagSession["kind"];
  room: string | null;
  subject: string | null;
  sides: { member: number; name: string; account: boolean; address: string | null; joined: number }[];
  events: DiagEvent[];
}

export interface InviteRow {
  id: number;
  kind: "invite" | "reset";
  note: string;
  user: string | null;
  createdBy: string | null;
  createdAt: number;
  expiresAt: number;
  usedAt: number | null;
  usedBy: string | null;
}

export interface CardSave {
  /** Its name on the card: what designates it. */
  id: string;
  title: string;
  size: number;
  /** PlayStation saves: the icon's frames, 16×16 RGBA, base64. */
  icon?: string[];
  /** PS2 saves: the icon, a 3D model, drawn (PNG, base64). */
  picture?: string;
}

/** One of the user's memory cards: named, of one console, inserted in
 * whichever game the user plays. */
export interface Card {
  id: number;
  name: string;
  console: DiscConsole;
  /** Unix seconds. */
  createdAt: number;
  updatedAt: number;
  formatted?: boolean;
  saves?: CardSave[];
  free?: number;
  capacity?: number;
  /** Why the card could not be read. */
  error: string | null;
}

export interface SaveState {
  slot: number;
  size: number;
  /** Unix seconds. */
  savedAt: number;
  screenshot: boolean;
  /** The BIOS it was saved with: it loads only with it. */
  bios: string | null;
}

/** A card's image: what the emulator inserts and writes back. */
/** `?user=` for another user's cards (administrators), with more parameters. */
const owner = (user?: number, more: Record<string, string> = {}) => {
  const q = new URLSearchParams(more);
  if (user !== undefined) q.set("user", String(user));
  const s = q.toString();
  return s ? `?${s}` : "";
};

export const cardUrl = (id: number, user?: number) => `/api/cards/${id}/data${owner(user)}`;

/** A code as DuckStation's database gives it (the server parses it). */
export interface FileCode {
  /** Its name, `\\` separating groups. */
  name: string;
  description: string | null;
  author: string | null;
  activation: string;
  /** "Gameshark" (supported) or "Assembly" (not). */
  kind: string;
  /** Named choices for its `?` digits, or a range. */
  options: [string, number][];
  range: [number, number] | null;
  overrides: {
    aspectRatio: string | null;
    cpuOverclock: number | null;
    ramMib: number | null;
    disableWidescreen: boolean;
  };
  body: string;
}

export interface GameCodes {
  /** The database is on the server (downloaded with the DATs). */
  available: boolean;
  patches: FileCode[];
  cheats: FileCode[];
}

export const api = {
  /** The signed-in user, or null. */
  me: async (): Promise<User | null> => {
    try {
      return await json<User>("/api/me");
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) return null;
      throw e;
    }
  },
  authConfig: () => json<AuthConfig>("/api/auth/config"),
  /** The open-source BIOSes (for visitors too, when they are allowed). */
  openBios: () => json<Bios[]>("/api/bios/open"),
  /** What a serial, or a cartridge's checksum (`rom-…`, see local-rom.ts), is
   * known as. */
  catalog: (console: Console, serial: string) =>
    json<CatalogEntry>(`/api/catalog/${console}/${encodeURIComponent(serial)}`),
  /** A serial's Redump name, tags and details (a disc from the computer). */
  catalogDetails: (console: Console, serial: string) =>
    json<CatalogEntry & { details: Details | null; detailsPending: boolean }>(
      `/api/catalog/${console}/${encodeURIComponent(serial)}/details?wait=false`,
    ),
  /** The BIOS and memory cards a game, or a disc from the computer
   * (`serial-<serial>`, `disc-<hash>`), was last played with. */
  lastUsed: (id: string) =>
    json<{ lastBios: string | null; lastCards: [number | null, number | null]; savedAt: number | null }>(`/api/games/${encodeURIComponent(id)}/last`),
  /** A serial's picture (its cover: "boxart"), for games from computers. */
  catalogImage: (console: Console, serial: string, kind: "boxart" | "title" | "snap" = "boxart", small = false) =>
    `/api/catalog/${console}/${encodeURIComponent(serial)}/images/${kind}${small ? "?size=small" : ""}`,
  /** A PlayStation serial's LibCrypt data (Redump's), when the serial
   * tells it; null otherwise. */
  catalogSbi: async (serial: string): Promise<Uint8Array | null> => {
    const r = await fetch(`/api/catalog/ps1/${encodeURIComponent(serial)}/sbi`, { credentials: "same-origin" }).catch(() => null);
    return r?.ok ? new Uint8Array(await r.arrayBuffer()) : null;
  },
  /** A PlayStation serial's codes; `build`: the disc's build hash. */
  catalogCodes: (console: DiscConsole, serial: string, build: string | null | undefined) =>
    json<GameCodes>(
      `/api/catalog/${console}/${encodeURIComponent(serial)}/codes${build ? `?build=${encodeURIComponent(build)}` : ""}`,
    ),
  login: (email: string, password: string) => send<User>("POST", "/api/auth/login", { email, password }),
  invite: (token: string) => json<Invite>(`/api/auth/invites/${encodeURIComponent(token)}`),
  register: (r: { token: string; email?: string; name?: string; password: string }) =>
    send<User>("POST", "/api/auth/register", r),
  /** Lets the desktop application in, by its secret's hash. */
  allowApp: (challenge: string) => send<{ code: string }>("POST", "/api/auth/app", { challenge }),
  logout: () => send<{ redirect: string | null }>("POST", "/api/auth/logout"),
  updateMe: (u: { name?: string; password?: string; currentPassword?: string; theme?: Theme }) => send<User>("PATCH", "/api/me", u),
  users: () => json<UserRow[]>("/api/admin/users"),
  deleteUser: (id: number) => send("DELETE", `/api/admin/users/${id}`),
  resetUser: (id: number) => send<{ id: number; token: string }>("POST", `/api/admin/users/${id}/reset`),
  invites: () => json<InviteRow[]>("/api/admin/invites"),
  settings: () => json<Settings>("/api/admin/settings"),
  /** For administrators. */
  unopenedFolders: () => json<UnopenedFolder[]>("/api/admin/folders"),
  saveSettings: (settings: Settings) => send<Settings>("PUT", "/api/admin/settings", settings),
  createInvite: (note: string) => send<{ id: number; token: string }>("POST", "/api/admin/invites", { note }),
  accessTokens: () => json<AccessToken[]>("/api/admin/tokens"),
  createAccessToken: (name: string, days: number) => send<{ id: number; token: string }>("POST", "/api/admin/tokens", { name, days }),
  deleteAccessToken: (id: number) => send("DELETE", `/api/admin/tokens/${id}`),
  deleteInvite: (id: number) => send("DELETE", `/api/admin/invites/${id}`),
  /** The user's memory cards (of a console), with their saves. */
  /** The user's cards (`user`: another user's, for administrators, as for
   * the calls below). */
  cards: (console?: DiscConsole, user?: number) => json<Card[]>(`/api/cards${owner(user, console ? { console } : {})}`),
  /** A new card, formatted. */
  createCard: (console: DiscConsole, name: string, user?: number) => send<Card>("POST", `/api/cards${owner(user)}`, { console, name }),
  renameCard: (id: number, name: string, user?: number) => send("PATCH", `/api/cards/${id}${owner(user)}`, { name }),
  deleteCard: (id: number, user?: number) => send("DELETE", `/api/cards/${id}${owner(user)}`),
  /** What the user's games saved in their cartridges, the latest first. */
  cartridgeSaves: (user?: number) => json<CartridgeSave[]>(`/api/cartridge-saves${owner(user)}`),
  /** What a game saved in its cartridge. */
  cartridgeSaveUrl: (game: string, user?: number) => `/api/games/${encodeURIComponent(game)}/save${owner(user)}`,
  uploadCartridgeSave: (game: string, data: ArrayBuffer, user?: number) =>
    fetch(`/api/games/${encodeURIComponent(game)}/save${owner(user, { upload: "true" })}`, { method: "PUT", body: data }).then(check),
  deleteCartridgeSave: (game: string, user?: number) => send("DELETE", `/api/games/${encodeURIComponent(game)}/save${owner(user)}`),
  deleteSave: (card: number, save: string, user?: number) =>
    send("DELETE", `/api/cards/${card}/saves/${encodeURIComponent(save)}${owner(user)}`),
  /** Copies (or moves) a save to another card of the same console. */
  copySave: (card: number, save: string, to: number, move: boolean, user?: number) =>
    send("POST", `/api/cards/${card}/saves/${encodeURIComponent(save)}/copy${owner(user)}`, { to, move }),
  /** A whole card image, from a file the user chose: replaces the card's. */
  uploadCard: (id: number, data: ArrayBuffer, user?: number) =>
    fetch(`/api/cards/${id}/data${owner(user, { upload: "true" })}`, { method: "PUT", body: data }).then(check),
  cardUrl,
  /** The icons of a PS2 card's saves (see save-icon.ts); `written`: when
   * the card was, as they change with it. */
  cardIcons: async (id: number, written: number, user?: number): Promise<Uint8Array> => {
    const r = await fetch(`/api/cards/${id}/icons${owner(user, { t: String(written) })}`);
    if (!r.ok) throw new Error(`the icons: HTTP ${r.status}`);
    return new Uint8Array(await r.arrayBuffer());
  },
  /** A game started here (for the administrators' activity log). */
  played: (game: string) => send("POST", `/api/games/${encodeURIComponent(game)}/played`),
  /** The latest activity (of a user, or everyone's), before an entry. */
  activity: (q: { user?: number; before?: number; limit?: number } = {}) => {
    const p = new URLSearchParams();
    for (const [k, v] of Object.entries(q)) if (v !== undefined) p.set(k, String(v));
    return json<ActivityEntry[]>(`/api/admin/activity${p.size ? `?${p}` : ""}`);
  },
  /** The recorded sessions, before a time. */
  diagnostics: (before?: number) => json<DiagSession[]>(`/api/admin/diagnostics${before ? `?before=${before}` : ""}`),
  diagnosticsOf: (id: string) => json<DiagDetail>(`/api/admin/diagnostics/${encodeURIComponent(id)}`),
  /** The servers direct connections use, for the connection test. */
  iceServers: async () => (await json<{ ice: RTCIceServer[] }>("/api/netplay/ice")).ice,
  /** The games played (by a user, or by each). */
  playedGames: (user?: number) => json<PlayedGame[]>(`/api/admin/played${owner(user)}`),
  /** Records the cards a game is played with, chosen again next time. */
  setGameCards: (game: string, cards: [number | null, number | null]) =>
    send("PUT", `/api/games/${encodeURIComponent(game)}/cards`, { cards }),
  states: (id: string) => json<SaveState[]>(`/api/games/${encodeURIComponent(id)}/states`),
  /** (`all`: of the consoles only listed too.) */
  bios: () => json<Bios[]>("/api/bios?all=true"),
  firmware: () => json<Firmware[]>("/api/firmware?all=true"),
  games: () => json<GameListItem[]>("/api/games?all=true"),
  cartridgeCounts: () => json<CartridgeCounts[]>("/api/cartridges"),
  cartridges: (console: Cartridges) => json<CartridgeTitle[]>(`/api/cartridges/${console}`),
  /** Answers at once, with what is known of it (see `detailsPending`). */
  game: (id: string) => json<GameDetail>(`/api/games/${encodeURIComponent(id)}?wait=false`),
  /** A PlayStation game's cheat and patch codes (DuckStation's database). */
  codes: (id: string) => json<GameCodes>(`/api/games/${encodeURIComponent(id)}/codes`),
  room: (code: string) =>
    json<{ game: string | null; bios: string | null; full: boolean }>(`/api/netplay/rooms/${encodeURIComponent(code)}`),
  /** Records the BIOS a game is started with, preselected next time. */
  setBios: (id: string, bios: string) =>
    fetch(`/api/games/${encodeURIComponent(id)}/bios`, { method: "PUT", body: bios }),
  rescan: () => fetch("/api/library/rescan", { method: "POST" }).then(check),
};

/** A game's picture; `small`: a copy of a few KB, for a list. */
export const image = (id: string, kind: "boxart" | "title" | "snap", small = false) =>
  `/api/games/${encodeURIComponent(id)}/images/${kind}${small ? "?size=small" : ""}`;

/** The region of a game, from its Redump tags or its serial. */
export function gameRegion(game: Game): Bios["region"] | null {
  const tags = game.tags.join(" ");
  if (/\b(Europe|Germany|France|Spain|Italy|UK|Australia|Netherlands|Sweden|Scandinavia)\b/.test(tags)) return "PAL";
  if (/\b(USA|Canada)\b/.test(tags)) return "NTSC-U";
  if (/\b(Japan|Asia|Korea)\b/.test(tags)) return "NTSC-J";
  const prefix = game.serial?.slice(0, 4) ?? "";
  if (/^S[CL]E[SD]$/.test(prefix)) return "PAL";
  if (/^S[CL]U[SD]$/.test(prefix)) return "NTSC-U";
  if (/^S[CL]P[SM]$|^SLPM$|^SCPS$/.test(prefix)) return "NTSC-J";
  return null;
}
