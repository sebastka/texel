// What the BIOS page says of each console.

import type { Bios, Platform } from "./api";

/** A card: its title, then paragraphs and lists (name, text). */
export type InfoCard = [string, ...(string | [string, string][])[]];

export interface BiosPage {
  cards: InfoCard[];
  /** Said when the library has none; absent: the console has no such image. */
  empty?: string;
  regions: Bios["region"][];
  /** The open-source BIOS's project, and its commits' address. */
  repo?: [string, string];
}

const LISTED_ONLY = "Texel does not emulate this console yet: its BIOSes and games are listed only.";

const CARTRIDGE_REGIONS: Bios["region"][] = ["any", "NTSC", "Overseas", "PAL", "NTSC-U", "NTSC-J", "NTSC-Asia", "unknown"];

const NO_INTRO_BIOS: InfoCard = [
  "In Texel",
  "These are the files of the games' directory that No-Intro names [BIOS], or after a chip. Texel does not emulate this console yet: they are listed only.",
  "The copy of No-Intro's list Texel downloads leaves the BIOSes out: they are marked as unchecked, which says nothing against them.",
];

const GAME_BOY_BIOS: InfoCard = [
  "In Texel",
  "Games start without it. To see the console's own start, choose it on a game's page: Texel then uses the World version listed here.",
  "The copy of No-Intro's list Texel downloads leaves the BIOSes out: they are marked as unchecked, which says nothing against them.",
];

export const BIOS_PAGES: Record<Platform, BiosPage> = {
  ps1: {
    cards: [
      [
        "What it is",
        "The console's firmware: it starts the console, shows the Sony logo, checks the disc and boots it. Games also use it for memory cards, controllers and CD access.",
        "The emulator needs a real one, dumped from a console.",
      ],
      [
        "Regions",
        "Each region has its own BIOS, and a console only boots discs of its region:",
        [
          ["NTSC-U", "North America (USA, Canada). 60 Hz; SLUS and SCUS discs."],
          ["PAL", "Europe, Australia and other PAL countries. 50 Hz; SLES and SCES discs."],
          ["NTSC-J", "Japan and Asia. 60 Hz; SLPS, SLPM and SCPS discs."],
        ],
        "Game pages pick a BIOS of the game's region, the newest one by default. The PSP's emulator BIOS and OpenBIOS are region-free.",
      ],
      [
        "Versions",
        "Sony revised the BIOS over the console's life. What matters most is its kernel, the code games call into: the 1994 one (v1.0 and v2.0) has bugs and lacks functions later games use; the 1995 one (v2.2 onwards) is the most compatible.",
        "For playing, any BIOS from v2.2 on of the game's region works. Later versions mostly changed the menu, and v4.0 added Sound Scope, the CD player's music visualiser.",
      ],
      [
        "Verified dumps",
        "A verified BIOS matches a dump listed by Redump (or libretro, for the PSP's): an unmodified copy of the original ROM.",
        "Unknown dumps may be patched, to skip the logo or region checks, or damaged. OpenBIOS is built from source: no list of checksums exists for it.",
      ],
    ],
    empty: "No BIOS found: put 512 KiB BIOS images in the library's ps1/bios/ directory.",
    regions: ["NTSC-U", "PAL", "NTSC-J", "any", "unknown"],
    repo: ["PCSX-Redux", "https://github.com/grumpycoders/pcsx-redux/commit/"],
  },
  ps2: {
    cards: [
      [
        "What it is",
        "The PlayStation 2's firmware: 4 MiB, with the console's kernel, its menus and browser, the I/O processor's drivers, and what runs PlayStation discs.",
        "The emulator boots a real one, dumped from a console, then starts the game directly. A BIOS can also be started on its own, to its browser.",
      ],
      [
        "Regions",
        "As for the PlayStation, each region has its own BIOS:",
        [
          ["NTSC-U", "North America. SLUS and SCUS discs."],
          ["PAL", "Europe, Australia and other PAL countries. SLES and SCES discs."],
          ["NTSC-J", "Japan. SLPS, SLPM and SCPS discs."],
          ["NTSC-Asia, NTSC-China", "Other Asian models, with their own menus."],
        ],
        "Game pages pick a BIOS of the game's region, the newest one by default.",
      ],
      [
        "Versions",
        "Sony revised the BIOS for each hardware revision, from v1.00 (the Japanese launch model, 2000) to v2.30 (the last slim models, 2008). The models are listed by name: one image serves several.",
        "Games start directly, without the browser, so any version of the game's region should do; the newer, the more consoles' worth of fixes.",
      ],
      [
        "Verified dumps",
        "A verified BIOS matches a dump listed in Redump's PlayStation 2 BIOS DAT: an unmodified copy of the original ROM.",
        "Unknown dumps may be patched or damaged. OpenPS2BIOS, an open-source replacement, is built from source: no list of checksums exists for it.",
      ],
    ],
    empty: "No BIOS found: put 4 MiB PlayStation 2 BIOS images in the library's ps2/bios/ directory.",
    regions: ["NTSC-U", "PAL", "NTSC-J", "NTSC-Asia", "NTSC-China", "any", "unknown"],
    repo: ["OpenPS2BIOS", "https://github.com/TamaribaEmu/OpenPS2BIOS/commit/"],
  },
  psp: {
    cards: [
      [
        "No BIOS image",
        "The PSP has no BIOS image to add here. Its system software is in the console's flash memory, and Sony's updates replaced it over the years; many games carry the update they need on their disc.",
        "PSP emulators usually provide its functions themselves.",
      ],
      ["In Texel", "Texel does not emulate this console yet: its games are listed only."],
    ],
    regions: [],
  },
  nes: {
    cards: [
      [
        "No BIOS",
        "The NES has none: a cartridge's own program runs as soon as the console is on.",
        "What is listed here comes from other hardware that has one: Sharp's Famicom machines and shop demonstration units, for example.",
      ],
      NO_INTRO_BIOS,
    ],
    regions: CARTRIDGE_REGIONS,
  },
  gb: {
    cards: [
      [
        "What it is",
        "The Game Boy has a tiny one, 256 bytes, called its boot ROM: it scrolls Nintendo's logo down the screen, checks that the cartridge has the same logo, and starts the game.",
        "Games run without it: Texel needs it only to start as the console does.",
      ],
      ["Versions", "The first Japanese consoles, those sold after, and the Game Boy Pocket have one each. The Super Game Boy, which plays these games on a Super Nintendo, has its own."],
      GAME_BOY_BIOS,
    ],
    regions: CARTRIDGE_REGIONS,
  },
  snes: {
    cards: [
      [
        "Chips' programs",
        "The Super Nintendo has no BIOS, but some cartridges hold a chip with a program of its own: the DSP of Super Mario Kart and Pilotwings, the CX4 of Mega Man X2 and X3, the ST010, ST011 and ST018. The Super Game Boy has one too.",
        "They are dumped apart from the games, and some dumps of a game have the program at their end.",
      ],
      [
        "In Texel",
        "Games look for their chip's program here by themselves. The DSP-3, the DSP-4, the ST010, the ST011 and the ST018 need it; the DSP-1 and the DSP-2 play without it too. The CX4's is not used, and Texel has its own version of the Super Game Boy's colours and frames.",
        "The copy of No-Intro's list Texel downloads leaves these files out: they are marked as unchecked, which says nothing against them.",
      ],
    ],
    regions: CARTRIDGE_REGIONS,
  },
  n64: {
    cards: [
      [
        "What it is",
        "The Nintendo 64 has a very small one, in the chip that manages the controllers and the cartridge's protection (PIF): it starts the game, and nothing else. There is no menu.",
        "Emulators usually do its work themselves.",
      ],
      ["Regions", "One for North America and Japan, one for Europe, and one for Brazil."],
      NO_INTRO_BIOS,
    ],
    regions: CARTRIDGE_REGIONS,
  },
  gbc: {
    cards: [
      [
        "What it is",
        "The Game Boy Color's boot ROM, 2 KiB: it shows the logo in colours, checks the cartridge and starts it. It also gives colours to the games of the first Game Boy, chosen by the game or by the buttons held.",
        "Games run without it: Texel needs it only to start as the console does, and has those colours without it.",
      ],
      GAME_BOY_BIOS,
    ],
    regions: CARTRIDGE_REGIONS,
  },
  gba: {
    cards: [
      [
        "What it is",
        "The Game Boy Advance's firmware, 16 KiB: it shows the logo and starts the cartridge, then stays there for the games, which call its functions (divisions, unpacking of pictures, sound).",
        "An emulator needs it, or a replacement that does the same.",
      ],
      NO_INTRO_BIOS,
    ],
    regions: CARTRIDGE_REGIONS,
  },
  gamecube: {
    cards: [
      [
        "What it is",
        "The GameCube's firmware, 2 MiB, also called IPL: it starts the console with its animated cube, has the menu for memory cards, the date and the sound, and starts the disc.",
        LISTED_ONLY,
      ],
      [
        "Regions",
        "There are two kinds:",
        [
          ["NTSC", "North American and Japanese consoles, which share the same images."],
          ["PAL", "Europe and Australia."],
        ],
      ],
      ["Versions", "Nintendo made few: 1.0, 1.1 and 1.2. Version 1.2 is also that of the later console without the digital video output (DOL-101)."],
      [
        "Verified dumps",
        "A verified BIOS matches a dump listed in Redump's GameCube BIOS DAT: an unmodified copy of the original ROM.",
        "Unknown dumps may be patched, damaged, or not a GameCube BIOS at all: images are told by their size and checksum.",
      ],
    ],
    empty: "No BIOS found: put 2 MiB GameCube BIOS images in the library's gamecube/bios/ directory.",
    regions: ["NTSC", "PAL", "any", "unknown"],
  },
  sg1000: {
    cards: [
      [
        "No BIOS",
        "The SG-1000 has none: a cartridge's own program runs as soon as the console is on. The Othello Multivision, a console of another maker that plays the same games, has one: a game of Othello.",
      ],
      NO_INTRO_BIOS,
    ],
    regions: CARTRIDGE_REGIONS,
  },
  mastersystem: {
    cards: [
      [
        "What it is",
        "The Master System's firmware shows Sega's logo, checks the cartridge and starts it. Many consoles have a game in it, played without a cartridge: Alex Kidd in Miracle World, Hang On, Sonic The Hedgehog.",
        "Games run without it: Texel needs it only to start as the console does.",
      ],
      NO_INTRO_BIOS,
    ],
    regions: CARTRIDGE_REGIONS,
  },
  megadrive: {
    cards: [
      [
        "What it is",
        "The first Mega Drives have none. Later ones have a very small one, which checks that the cartridge is licensed.",
        "Most of what is listed here is the Mega-CD's (Sega CD in North America): the drive cannot start a disc without its BIOS, and has one for each region and model.",
      ],
      NO_INTRO_BIOS,
    ],
    regions: CARTRIDGE_REGIONS,
  },
  saturn: {
    cards: [
      [
        "What it is",
        "The Saturn's firmware, 512 KiB: it starts the console, checks the disc and boots it. It also has the CD player and the screen that manages saved games.",
        LISTED_ONLY,
      ],
      [
        "Regions",
        "There are two kinds:",
        [
          ["NTSC-J", "Japanese consoles, Sega's and those other makers sold (Hitachi's Hi-Saturn)."],
          ["Overseas", "North American and European consoles, which share the same images."],
        ],
      ],
      ["Versions", "From 1.00 (the Japanese launch model, 1994) to 1.01, and 1.02 for the Hi-Saturn."],
      [
        "Verified dumps",
        "Redump has no list of Saturn BIOSes: a verified one matches a dump listed by MAME, the arcade and console emulator.",
        "Unknown dumps may be patched, damaged, or not a Saturn BIOS at all: images are told by their size and checksum.",
      ],
    ],
    empty: "No BIOS found: put 512 KiB Saturn BIOS images in the library's saturn/bios/ directory.",
    regions: ["NTSC-J", "Overseas", "any", "unknown"],
  },
  dreamcast: {
    cards: [
      [
        "What it is",
        "The Dreamcast's firmware, 2 MiB: it starts the console with its swirl, has the menu for the memory cards (VMUs), the music player and the clock, and boots the disc.",
        LISTED_ONLY,
      ],
      [
        "Regions",
        "The same image serves every region: the console's region, language and settings are in a small flash memory apart (128 KiB), which is not listed here. Only the first Japanese consoles had a version of their own.",
      ],
      ["Versions", "1.004 (the first Japanese consoles), 1.01c, 1.01d (the most common), and 1.022, from the last consoles."],
      [
        "Verified dumps",
        "Redump has no list of Dreamcast BIOSes: a verified one matches a dump listed by MAME, the arcade and console emulator.",
        "Unknown dumps may be patched, damaged, or not a Dreamcast BIOS at all: images are told by their size and checksum.",
      ],
    ],
    empty: "No BIOS found: put 2 MiB Dreamcast BIOS images in the library's dreamcast/bios/ directory.",
    regions: ["any", "NTSC-J", "unknown"],
  },
};
