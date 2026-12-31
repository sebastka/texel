// Turning metadata into words: tags, languages, regions, BIOS descriptions
// and what verification means.

import biosNotes from "../../crates/library/src/bios-notes.json";
import { isCartridges } from "./platforms";
import { gameRegion, type Bios, type Game, type GameDetail } from "./api";

const LANGUAGES: Record<string, string> = {
  En: "English",
  Fr: "French",
  De: "German",
  Es: "Spanish",
  It: "Italian",
  Nl: "Dutch",
  Pt: "Portuguese",
  Sv: "Swedish",
  No: "Norwegian",
  Da: "Danish",
  Fi: "Finnish",
  Pl: "Polish",
  Ru: "Russian",
  Ja: "Japanese",
  Ko: "Korean",
  Zh: "Chinese",
  Ca: "Catalan",
  El: "Greek",
  Cs: "Czech",
  Hu: "Hungarian",
  Tr: "Turkish",
  "Pt-BR": "Portuguese (Brazil)",
};

const REGION_NAMES: Record<Bios["region"], string> = {
  "NTSC-U": "North America (NTSC-U)",
  PAL: "Europe and Australia (PAL)",
  "NTSC-J": "Japan and Asia (NTSC-J)",
  any: "every region (region-free)",
  unknown: "unknown region",
  "NTSC-Asia": "Asia (NTSC)",
  "NTSC-China": "China (NTSC)",
  NTSC: "North America and Japan (NTSC)",
  Overseas: "North America and Europe",
};

/** Notes on Redump tags other than regions and languages. */
const TAG_NOTES: Record<string, string> = {
  EDC: "A pressing variant: some sectors carry error-detection codes that other pressings lack. Redump lists it separately.",
  Demo: "A demo disc.",
  Beta: "A pre-release version.",
  Proto: "A prototype.",
  Unl: "Unlicensed: made without the console maker's approval. Many were sold all the same.",
  "SGB Enhanced": "Has colours or a frame of its own when played on a Super Nintendo, through the Super Game Boy.",
  "GB Compatible": "A Game Boy Color game that also runs on the first Game Boy.",
  "Rumble Version": "The cartridge has a motor that makes it shake.",
  Aftermarket: "Made after the console's time.",
  Pirate: "A pirated cartridge.",
  "Bad dump": "Known to be damaged or incomplete.",
  Alt: "Another version, not told apart otherwise.",
  NP: "Nintendo Power: sold in Japan as a download to a rewritable cartridge.",
};

/** A title as shown: Redump's "Sims, The - Bustin' Out" reads "The Sims -
 * Bustin' Out". Sorting keeps Redump's, under S. */
const ARTICLE = /^(.+?), (The|A|An|Le|La|Les|L'|Der|Die|Das|El|Los|Las|Il|Lo|Gli|De|Het)(?= - |$)/;
export function shownTitle(title: string): string {
  return title.replace(ARTICLE, (_, rest: string, article: string) => `${article}${article.endsWith("'") ? "" : " "}${rest}`);
}

export interface Tags {
  regions: string[];
  languages: string[];
  other: { tag: string; note: string | null }[];
}

export function parseTags(tags: string[]): Tags {
  const out: Tags = { regions: [], languages: [], other: [] };
  for (const tag of tags) {
    const parts = tag.split(",").map((p) => p.trim());
    if (parts.every((p) => p in LANGUAGES)) {
      out.languages.push(...parts.map((p) => LANGUAGES[p] ?? p));
    } else if (/^(Europe|USA|Japan|Asia|Korea|World|Australia|Canada|Brazil|Germany|France|Spain|Italy|UK|Netherlands|Sweden|Scandinavia|Russia|China|Taiwan|New Zealand|Hong Kong|Argentina|Unknown)(, .+)*$/.test(tag)) {
      out.regions.push(...parts);
    } else {
      // "SGB Enhanced, GB Compatible" is two of them.
      const notes = [tag, ...parts].map((p) => TAG_NOTES[p]).filter((n) => n);
      out.other.push({ tag, note: [...new Set(notes)].join(" ") || null });
    }
  }
  // Single-language releases have no language tag: infer it.
  if (!out.languages.length) {
    if (out.regions.includes("USA") || out.regions.includes("UK") || out.regions.includes("Australia")) out.languages.push("English");
    if (out.regions.includes("Japan")) out.languages.push("Japanese");
  }
  return out;
}

export function regionName(region: Bios["region"]): string {
  return REGION_NAMES[region];
}

export function year(date: string | null | undefined): string {
  return date?.slice(0, 4) ?? "";
}

/** Dates are shown as YYYY-MM-DD (or YYYY-MM, YYYY when less is known). */
export function formatDate(date: string | null | undefined): string | null {
  if (!date) return null;
  const [y, m, d] = date.split("-").map(Number);
  if (!y) return null;
  const pad = (n: number) => String(n).padStart(2, "0");
  return [String(y).padStart(4, "0"), m ? pad(m) : null, m && d ? pad(d) : null].filter(Boolean).join("-");
}

/** A moment, in local time: "YYYY-MM-DD HH:MM". */
export function formatDateTime(when: Date): string {
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${when.getFullYear()}-${pad(when.getMonth() + 1)}-${pad(when.getDate())} ${pad(when.getHours())}:${pad(when.getMinutes())}`;
}

export function formatSize(bytes: number): string {
  if (bytes >= 2 ** 30) return `${(bytes / 2 ** 30).toFixed(1)} GiB`;
  if (bytes >= 2 ** 20) return `${(bytes / 2 ** 20).toFixed(0)} MiB`;
  return `${(bytes / 2 ** 10).toFixed(0)} KiB`;
}

/** The first sentence of a summary, for lists. */
export function firstSentence(text: string | null | undefined): string {
  if (!text) return "";
  const m = /^(.+?[.!?])(\s|$)/.exec(text);
  return m?.[1] ?? text;
}

// --- Verification ------------------------------------------------------------

export type VerifyState = "verified" | "mismatch" | "pending" | "unidentified" | "unreadable" | "converted";

export function verifyState(g: Game): VerifyState {
  if (g.error) return "unreadable";
  if (g.converted) return "converted";
  if (g.verified === true) return "verified";
  if (g.verified === false) return g.name ? "mismatch" : "unidentified";
  return "pending";
}

export const VERIFY_LABELS: Record<VerifyState, string> = {
  verified: "Verified",
  mismatch: "Modified or bad dump",
  pending: "Checking…",
  unidentified: "Unknown to Redump",
  unreadable: "Unreadable",
  converted: "Converted",
};

/** The same, for a cartridge. */
export const verifyLabel = (g: Game): string =>
  verifyState(g) === "unidentified" && isCartridges(g.console) ? "Not in No-Intro" : VERIFY_LABELS[verifyState(g)];

export const NO_INTRO_EXPLAINED =
  "No-Intro is a preservation project that catalogues cartridges, with the size and checksums of a clean dump of each. " +
  "Texel uses the copy of its list that libretro publishes.";

export const REDUMP_EXPLAINED =
  "Redump is a preservation project that catalogues retail discs: every disc is dumped by several people with " +
  "different drives, and listed only once the dumps match, with the size and checksums of each track.";

export function verifyExplanation(g: GameDetail): string {
  if (isCartridges(g.console)) {
    if (g.verified) {
      return (
        `This ROM has the size and the CRC-32 checksum of "${g.name}" in No-Intro's list: a complete, unmodified dump of the cartridge. ` +
        "In a zip, the checksum is the one the zip records."
      );
    }
    if (g.verified === null) return "No-Intro's list is not downloaded yet.";
    return (
      "The list has no ROM with this checksum. That is usual for prototypes, homebrew and late additions, which libretro's copy " +
      "often leaves out; for an ordinary release, the ROM may be modified or damaged."
    );
  }
  const tracks = g.files.length;
  const t = tracks === 1 ? "its track" : `all ${tracks} tracks`;
  switch (verifyState(g)) {
    case "verified":
      return (
        `This copy is identical, bit for bit, to the Redump dump "${g.name}": ${t} have the same size and SHA-1 ` +
        "checksum. It is a complete, unmodified image of the original disc: no read errors, no patches, translations " +
        "or cracks, no missing audio tracks."
      );
    case "mismatch":
      return (
        `The disc was identified as "${g.name}" (from its serial or track sizes), but its checksums differ from ` +
        "Redump's. The image may have read errors, be modified (patched, translated, cracked), or use another layout: " +
        "all tracks merged into one BIN, an ISO without the audio tracks, or a different pressing. It may still play " +
        "fine; the tracks below show where it differs."
      );
    case "unidentified":
      if (g.files.every((f) => /\.exe$/i.test(f.name))) return "This is a program (homebrew, or a Net Yaroze game), not a disc: Redump lists discs only.";
      return (
        "No Redump entry matches this disc's serial, track sizes or checksums. It may be a homebrew or unreleased " +
        "disc, a modified image, or a dump in an unusual layout. It may still play fine."
      );
    case "pending":
      return "The server is computing the checksums of every track in the background; reload the page in a while.";
    case "converted":
      return (
        `The disc was identified as ${g.name ? `"${g.name}"` : "none Redump lists"}. Its image was converted to a smaller format (RVZ), which ` +
        "leaves out the disc's filler: it cannot be compared with Redump's checksums, which are of the whole disc."
      );
    case "unreadable":
      return `The server could not read the disc: ${g.error ?? "unknown error"}.`;
  }
}

// --- BIOS ----------------------------------------------------------------------

/** "05/10/95" (mm/dd/yy, from Sony ROMs) → "1995-05-10"; ISO dates as they are. */
export function biosDate(b: Bios): string | null {
  if (/^\d{4}-\d{2}-\d{2}$/.test(b.date ?? "")) return b.date;
  const m = /^(\d\d)\/(\d\d)\/(\d\d)$/.exec(b.date ?? "");
  if (!m) return null;
  const y = Number(m[3]) < 70 ? `20${m[3]}` : `19${m[3]}`;
  return `${y}-${m[1]}-${m[2]}`;
}

/** Console models from Redump's description: retail (SCPH) and debugging (DTL). */
export function biosModels(b: Bios): { retail: string[]; debug: string[] } {
  const list = (b.model ?? "").split(" (")[0]?.split("/").filter(Boolean) ?? [];
  return { retail: list.filter((m) => m.startsWith("SCPH")), debug: list.filter((m) => m.startsWith("DTL")) };
}

/** A BIOS image's own name, from its file: the entry of a zip (`dir/x.zip#x.bin`)
 * or the file, without its directories or extension ("x"). */
export function biosFileName(file: string): string {
  const image = file.slice(file.lastIndexOf("#") + 1);
  const name = image.slice(image.lastIndexOf("/") + 1);
  return name.replace(/\.(bin|rom|bios?)$/i, "") || name;
}

export function biosName(b: Bios): string {
  if (b.variant) {
    if (!b.version) return b.variant;
    return `${b.variant} · ${/^\d/.test(b.version) ? "v" : ""}${b.version}`;
  }
  const { retail } = biosModels(b);
  const base = retail.length ? retail.join(", ") : biosFileName(b.file);
  return `${base} · v${b.version ?? "?"}`;
}

/** What a BIOS is, for grouping. */
export function biosKind(b: Bios): "Console" | "PSP" | "OpenBIOS" | "OpenPS2BIOS" | "Other" {
  if (b.variant === "OpenBIOS") return "OpenBIOS";
  if (b.variant === "OpenPS2BIOS") return "OpenPS2BIOS";
  if (b.variant?.startsWith("PSP")) return "PSP";
  return b.variant ? "Other" : "Console";
}

/** The newest verified BIOS of each region, else the newest at all. */
export function preferredBios(list: Bios[]): Map<Bios["region"], Bios> {
  const best = new Map<Bios["region"], Bios>();
  for (const b of list) {
    const cur = best.get(b.region);
    const better =
      !cur ||
      (b.verified === true && cur.verified !== true) ||
      (b.verified === cur.verified && (biosDate(b) ?? "") > (biosDate(cur) ?? ""));
    if (better) best.set(b.region, b);
  }
  return best;
}

/** What sets known console BIOSes apart, by SHA-1 (a version and region can
 * have several images, e.g. v2.2 J: the SCPH-5000's and the SCPH-5903's).
 * The desktop application's too. Sources and details: docs/ps1-bios.md. */
const BIOS_NOTES: Record<string, { note: string } | undefined> = biosNotes;

/** What is worth knowing about a BIOS, beyond its version, date, region
 * and models (shown next to it). */
export function biosDescription(b: Bios, preferred: boolean): string {
  const { retail } = biosModels(b);
  const parts: string[] = [];
  if (b.variant === "OpenBIOS") {
    parts.push(
      "The open-source replacement BIOS of the PCSX-Redux project (MIT licence). It boots discs of every region, " +
        "with its own boot animation instead of Sony's logo, and has no menu without a disc. A reimplementation: " +
        "some games may not run on it.",
    );
  } else if (b.variant) {
    parts.push(`The PS1 emulator of ${b.variant}, based on the Japanese version ${b.version ?? "?"}. It boots discs of every region.`);
    if (b.verifiedBy === "libretro") parts.push("Redump does not list it; it matches the checksum libretro lists.");
  } else {
    const region =
      b.region === "NTSC-U" ? "North American" : b.region === "PAL" ? "European and Australian" : b.region === "NTSC-J" ? "Japanese and Asian" : null;
    if (region) parts.push(`Boots ${region} discs.`);
    const note = BIOS_NOTES[b.sha1]?.note;
    if (note) parts.push(note);
    else if (b.version === "1.0") parts.push("The first BIOS, from the launch consoles of December 1994.");
    else if (retail.some((m) => /^SCPH-10[0-2]$/.test(m))) parts.push("From the PSone, the smaller redesign of 2000.");
    else if (b.version?.startsWith("4.")) parts.push("A late revision, from the last generation of the original console.");
  }
  if (b.verified === false) parts.push("Not a known-good dump: it may be patched or damaged.");
  if (preferred) {
    parts.push(
      b.region === "any"
        ? "The default for games of regions without a BIOS of their own."
        : `The newest ${b.verified ? "verified " : ""}BIOS of its region here: the default for its games.`,
    );
  }
  return parts.join(" ");
}

/** The same, for a PlayStation 2 BIOS. */
export function ps2BiosDescription(b: Bios): string {
  const { retail } = biosModels(b);
  const parts: string[] = [];
  if (b.variant === "OpenPS2BIOS") {
    parts.push(
      "An experimental open-source replacement for the PlayStation 2 BIOS, written for emulators (MIT licence). " +
        "A reimplementation in its early days: many games may not run on it.",
    );
  } else {
    const region: Partial<Record<Bios["region"], string>> = {
      "NTSC-U": "North American",
      PAL: "European and Australian",
      "NTSC-J": "Japanese",
      "NTSC-Asia": "Asian",
      "NTSC-China": "Chinese",
    };
    const name = region[b.region];
    if (name) parts.push(`Boots ${name} discs, and PlayStation discs of the same region.`);
    if (retail.some((m) => /^SCPH-7\d{4}$/.test(m))) parts.push("From the slim PlayStation 2 (SCPH-70000 series), released in 2004.");
    else if (retail.some((m) => /^SCPH-[1-3]\d{4}$/.test(m))) parts.push("From the original, larger PlayStation 2.");
  }
  if (b.verified === false) parts.push("Not a known-good dump: it may be patched or damaged.");
  return parts.join(" ");
}

/** The same, for the consoles listed only. */
export function listedBiosDescription(b: Bios): string {
  const of: Partial<Record<Bios["region"], string>> = {
    NTSC: "From North American and Japanese consoles.",
    PAL: "From European and Australian consoles.",
    "NTSC-J": "From Japanese consoles.",
    Overseas: "From North American and European consoles.",
    any: "From consoles of every region.",
  };
  const parts = [of[b.region] ?? ""];
  if (b.verified === false) parts.push("Not a known-good dump: it may be patched or damaged, or another file of that size.");
  return parts.filter(Boolean).join(" ");
}

export type Relevance = { level: "best" | "match" | "any" | "mismatch"; text: string };

export function biosRelevance(b: Bios, game: Game, preferred: Map<Bios["region"], Bios>): Relevance {
  const region = gameRegion(game);
  const verified = b.verified ? " Verified dump." : b.verified === false ? " Not a known-good dump." : "";
  if (b.region === "any") {
    // The default when no BIOS of the game's region is in the library.
    if (region && !preferred.has(region) && preferred.get("any")?.id === b.id) {
      return { level: "best", text: `Best match: region-free, and there is no ${region} BIOS in the library.${verified}` };
    }
    return { level: "match", text: `Region-free: boots discs of every region.${verified}` };
  }
  if (!region || b.region === "unknown") {
    return { level: "any", text: `The game's region is unknown: any BIOS may work.${verified}` };
  }
  if (b.region !== region) {
    return {
      level: "mismatch",
      text: `Region mismatch: ${b.region} BIOS, ${region} game.`,
    };
  }
  if (preferred.get(region)?.id === b.id) {
    return { level: "best", text: `Best match: same region (${region}), newest in the library.${verified}` };
  }
  return { level: "match", text: `Same region (${region}).${verified}` };
}

export function biosGames(b: Bios, games: Game[]): number {
  const own = games.filter((g) => g.console === b.console);
  const boots: Bios["region"][] = b.region === "NTSC" ? ["NTSC-U", "NTSC-J"] : b.region === "Overseas" ? ["NTSC-U", "PAL"] : [b.region];
  return b.region === "any" ? own.length : own.filter((g) => boots.includes(gameRegion(g) ?? "unknown")).length;
}
