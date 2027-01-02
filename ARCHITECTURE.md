# Architecture

How Texel is put together: the server, the web app, the desktop app and the emulation cores, then the tools to work on them. [README.md](README.md) says what Texel is and how to run it; [DECISIONS.md](DECISIONS.md) records why things are the way they are (cited below as D1, D2…).

## Overview

```mermaid
flowchart LR
  subgraph Browser
    page[Page<br>library, player, rooms]
    emu[Emulation worker<br>the console's core, WebAssembly]
    draw[Drawing worker<br>PS1, PS2: WebGPU or software]
    vu1[VU1 worker<br>PS2]
    warm[Compiling worker<br>PS2]
    audio[Audio worklet]
    page --- emu
    emu --- draw
    emu --- vu1
    emu --- warm
    emu --- audio
  end
  subgraph Desktop[Desktop app]
    ui[Interface<br>Qt Quick, Kirigami]
    applib[Library, saves, rooms<br>texel_desktop]
    native[Console's thread<br>the same cores, native]
    ui --- applib
    applib --- native
  end
  subgraph Server
    api[HTTP API and web app]
    lib[Library scan<br>identification, verification]
    meta[Metadata<br>DATs, artwork, details]
    rooms[Netplay rooms]
    api --- lib
    api --- meta
    api --- rooms
  end
  page -- HTTPS, WebSocket, WebTransport --> api
  emu -- discs' sectors, cartridges --> api
  applib -- the same API --> api
  page <-. inputs between players, WebRTC .-> applib
  lib -- read-only --> files[(Library directories<br>discs, cartridges, BIOSes)]
  applib --> own[(The computer's own folders)]
  meta --> state[(State directory<br>caches)]
  api --> db[(MariaDB<br>users, saves, states)]
  meta -- internet --> sources[Redump, No-Intro, libretro,<br>Wikipedia, Wikidata, IGDB]
```

The emulators run entirely in the browser, or in the desktop app: the server serves the web app, the BIOS images, the cartridges' ROMs and the discs' sectors (on demand), keeps each user's memory cards, cartridge saves and save states, and relays netplay rooms' input. It never runs a console.

## Repository

| Path | |
|---|---|
| `crates/ps1` | The PlayStation emulator: CPU (interpreted, and compiled to WebAssembly in browsers), GTE, GPU, CD-ROM, MDEC, SPU, controllers, memory cards |
| `crates/ps1-gpu` | The PlayStation's scaled drawing on the GPU (wgpu compute shaders), replaying what the software GPU records |
| `crates/ps2` | The PlayStation 2 emulator: the Emotion Engine (interpreted, and compiled to WebAssembly in browsers), the vector units (likewise), the VIFs, the GIF, the Graphics Synthesizer, the IPU, and the I/O processor (on `crates/ps1`'s CPU) with its devices |
| `crates/ps2-gpu` | The PlayStation 2's Graphics Synthesizer on the GPU (wgpu compute shaders), drawing what the software GS records |
| `crates/gb` | The Game Boy and Game Boy Color emulator: CPU, picture dot by dot, sound, cartridges and their clock (D303); the colours old games have on a Game Boy Color (D305); the Super Game Boy, the printer, cheat codes (D310), two consoles linked (D311) |
| `crates/gba` | The Game Boy Advance emulator, with a start-up program of its own in place of the console's BIOS (D313), and its cheat codes (D317) |
| `crates/nes` | The NES and Famicom emulator, and the boards of their cartridges (D314) |
| `crates/snes` | The Super Nintendo and Super Famicom emulator, and the chips of their cartridges (D332) |
| `crates/n64` | The Nintendo 64 emulator: processor and RSP (interpreted, and compiled to WebAssembly in browsers), RDP in software, the controllers and their paks, with a start-up of its own (D334) |
| `crates/n64-gpu` | The Nintendo 64's RDP on the GPU (a wgpu compute shader), to the same bits as the software one (D334) |
| `crates/cartridge` | What surrounds a console played from cartridges, for the browser and the desktop app: saves, clock, rewind, rooms' states, the consoles linked (D311, D321) |
| `crates/disc` | Disc layouts (CUE/BIN, ISO), discs made up around PlayStation programs (D261), raw sectors, ISO 9660, `SYSTEM.CNF`, SBI files, DuckStation's build hash |
| `crates/images` | Compressed disc images: CHD, PBP, zips (with their seek indexes), for the server and the browser (D194) |
| `crates/cards` | Memory card images: their saves listed, copied, deleted, for the server and the browser (D122, D194) |
| `crates/web`, `crates/web-ps2` | The WebAssembly bindings of each emulator: two modules, each loaded only for its console |
| `crates/web-cartridge` | The cartridge consoles' WebAssembly module, loaded only for their games (D305, D311) |
| `crates/web-n64` | The Nintendo 64's WebAssembly module, loaded only for its games (D334) |
| `crates/web-files` | A third WebAssembly module, loaded only for compressed discs and memory cards from the player's computer (D194) |
| `crates/web-disc` | Disc images in the browser, for both modules: sectors fetched from the server on demand, through the worker |
| `crates/library` | The library, for the server and the desktop app: directories scanned, what each file is remembered between looks (D268), games identified and verified against Redump, artwork and descriptions found, cheat codes, the open-source BIOSes (D252) |
| `crates/server` | The server |
| `crates/native-jit` | What the browser does for the cores' compilers, natively: their WebAssembly modules translated to machine code with Cranelift, and the memory they run in (D253) |
| `crates/player` | A console played natively: its thread, its picture (wgpu, in a thread of its own, which VU1's thread gives what it draws, D278), sound and controllers (SDL 3), without an interface (D254) |
| `crates/desktop` | The desktop app without its interface: settings, library, memory cards, save states, the Texel server it is signed in to (D254, D255) |
| `crates/desktop-ffi` | The same as a C library (`include/texel.h`), for each system's own interface |
| `desktop/kde` | The interface for KDE Plasma: Qt Quick and Kirigami |
| `frontend` | The web app (TypeScript, Vite), and Node.js scripts that check the cores' compilers |
| `deploy` | An example Kubernetes deployment |
| `docs` | Reference notes (the PlayStation's BIOS versions) |

## The server

`crates/server` (Rust, axum, sqlx) starts serving at once; the library scan, the DATs' download and the open-source BIOSes' come after, in the background, and the library is scanned again periodically and on an administrator's request (D52, D54).

- **Library** (`library.rs`): each console's BIOS and game directories, several of each, merged (D52). BIOS images are identified by their content wherever they are, zipped or not: the PS1's by their version string, the PS2's by their ROM's file system and `ROMVER`; the PS2's other firmware (DVD player, arcade boards' BIOSes, the MechaCon's) and the GameCube's disc drive's are listed apart and never booted (D62). Games are found as CUE/BIN, ISO, BIN, CHD, PBP or zips of these, and identified by the serial in their `SYSTEM.CNF` (through libretro's Redump-derived DAT) or by their track sizes; Redump's names group multi-disc games. A game's YAML file (next to it, or named after its serial anywhere in its directories, D8) points to its details when the automatic lookup fails. A loose BIN gets Redump's CUE sheet, and a LibCrypt-protected PS1 disc Redump's SBI file (D19, D53, D54).
- **Consoles** (`platform.rs`): a `Platform` is a console whose games and BIOSes the library lists, a `Console` one that Texel emulates, with a player, memory cards and rooms. `/api/games` and `/api/bios` answer the emulated ones, and with `?all=true` every disc console and BIOS: desktop apps from before the others fail on a console they do not know (D300).
- **Cartridges** (`cartridge.rs`): one ROM a file, by the thousand, told by the CRC-32 their zip records and grouped by title once a scan. They have a list of their own per console (`/api/cartridges/{console}`), which the page asks for as the console is shown (D300).
- **Compressed images** (`images.rs`, `zipimage.rs`): CHD and PBP are decompressed by the server, which presents their tracks as BIN files (D11). Zipped images are read in the zip, without unpacking it: a deflated image is indexed once (a resume point every 4 MiB, kept in the state directory, about 1% of the image), then read from the nearest point (D51, D56).
- **Verification** (`verify.rs`): games are hashed in the background, track by track, against Redump's SHA-1s; hashes are kept in the database by path, size and modification time. Files read once in bulk (hashed, indexed) are dropped from the page cache as they are read (`pagecache.rs`).
- **Pictures of Net Yaroze games** (`previews.rs`, `texel_library::preview`): each game is run once in the background, without a screen; the frame with the most to see is kept in the cache, and served as its cover. The desktop app takes them as they are looked at (D289).
- **Metadata** (in `crates/library`: `dat.rs`, `artwork.rs`, `details.rs`, `infobox.rs`, `openbios.rs`, `codes.rs`): DATs, artwork and game details, cached in the state directory; the browser never contacts third parties (the server proxies the artwork). Artwork is looked for under Redump's name, then under the older names and other casings libretro-thumbnails keeps (D58). Lists ask for small copies (`?size=small`, `small.rs`), made once and kept next to the pictures (D318).

  | Source | Used for |
  |---|---|
  | [Redump](https://redump.info/downloads) game DATs | Canonical names, regions, languages; SHA-1 verification |
  | [Redump](https://redump.info/downloads) BIOS DATs | BIOS and firmware models, verification |
  | [Redump](https://redump.info/downloads) SBI files | Subchannel data of LibCrypt-protected PS1 discs |
  | [Redump](https://redump.info/downloads) CUE sheets | BIN files found without their CUE sheet |
  | [libretro-database](https://github.com/libretro/libretro-database) | Serial → Redump name |
  | libretro-thumbnails ([PS1](https://github.com/libretro-thumbnails/Sony_-_PlayStation), [PS2](https://github.com/libretro-thumbnails/Sony_-_PlayStation_2)) | Box art, title screens, in-game snapshots |
  | [PCSX-Redux](https://github.com/pcsx-redux/pcsx-redux) builds | OpenBIOS, the open-source PS1 BIOS (from the newest build) |
  | [OpenPS2BIOS](https://github.com/TamaribaEmu/OpenPS2BIOS) releases | The open-source PS2 BIOS (the newest release) |
  | [Wikipedia](https://en.wikipedia.org/) | Game descriptions (CC BY-SA, credited on the game page) |
  | [Wikidata](https://www.wikidata.org/) | Genres, developers, publishers, game modes, release date |
  | [IGDB](https://www.igdb.com/) (optional) | Fills what Wikipedia and Wikidata lack; rating |
  | [DuckStation's database](https://github.com/duckstation/chtdb) | PS1 cheat and patch codes (draw distance, 60 fps, widescreen...); each code is its author's (D67) |

- **Accounts** (`auth/`): OpenID Connect (the server is the client: authorization code with PKCE) or invitations (Argon2id passwords); the browser holds a session cookie only. Requests that change something must come from Texel's own pages (`Sec-Fetch-Site`, `Origin`) (D44).
- **Database** (`db.rs`): MariaDB or MySQL: users and sessions, invitations, memory cards (each user's own, per console), save states (with their screenshots), each game's chosen BIOS and cards, and verification hashes. The server creates its tables (D9, D48).
- **Netplay** (`netplay.rs`): rooms of up to 8 people under a short code, over WebSocket: the server routes the controllers' input and the room's messages; it runs no emulation. Rooms live in its memory: one replica (D16, D46). Inputs may also come as datagrams, over WebTransport (`webtransport.rs`, D69); members may also send them straight to each other, over WebRTC data channels (`ice.rs` for the STUN and TURN servers, the frontend's `peers.ts`, D197); and rooms may use rollback rather than lockstep (D68). All three are each room's, its host's choice (D196). Visitors' rooms and requests are limited per address (`limits.rs`, D195).
- **Diagnostics** (`diagnostics.rs`, the page's `diagnostics.ts`): while an administrator has it on, how rooms and games run is recorded, in the database (14 days) and as lines of the log (target `texel::diagnostics`). Browsers send their events with a key per session (a room's comes with its welcome), each saying how long ago it happened, so that one clock dates them all; the server adds what it sees of rooms, removes logins and shortens addresses.
- **Assistants** (`mcp.rs`, `access.rs`): `POST /mcp` answers the Model Context Protocol, one JSON answer a request and nothing kept between two, to clients of its version without a handshake (2026-07-28) and of the earlier ones. Eight tools, all to read: the library, what was played, the diagnostics. Off until an administrator turns it on, then with an access token, of which the database has the hash; names and addresses are taken out on the way (D326).
- **HTTP** (`api.rs`): the JSON API, BIOS and disc downloads (with ranges), and the web app, with the `Cross-Origin-Opener-Policy` and `Cross-Origin-Embedder-Policy` headers that `SharedArrayBuffer` needs (audio, the PS2's VU1 worker).

## The web app

`frontend` is a single-page app without a framework (`dom.ts`'s small `h()`): the library (`main.ts`; its lists of thousands keep only the rows near the screen on the page, `long-list.ts`, D318), the BIOS page, memory cards (`cards.ts`), accounts and administration, rooms (`room.ts`, `netplay.ts`), and the player (`player.ts`). What playing a console needs (its sound's rate, sticks, WebGPU) is in one table (`consoles.ts`); what the worker asks of its emulator, with what only some have (discs, memory cards, sticks) optional, in `machine.ts` (D304).

The player runs a console in workers:

- **Emulation worker** (`worker.ts`): the console's core (WebAssembly, D1, D26), paced by its audio (D3). A cartridge's ROM is loaded whole; a disc is read from the server sector by sector (`crates/web-disc`, D2). The PlayStations' cores compile their CPUs' code to WebAssembly modules as it runs (D30, D49); the cartridge consoles' are interpreters, which are fast enough.
- **Drawing**: where the browser has WebGPU, the cores' drawing runs on the GPU (`crates/ps1-gpu`, `crates/ps2-gpu`, D28, D29, D37, D39); the PS1's scaled drawing otherwise runs in software in a draw worker (`draw-worker.ts`), on another core (D40). Pictures drawn in software are shown through WebGL 2 (`paint.ts`): the PS1's as its VRAM holds them, read from the module's memory and unpacked by a shader, the PS2's as RGBA; on a 2D canvas where there is no WebGL 2 (D64).
- **Audio**: samples go to an audio worklet (`audio-worklet.ts`) through a ring in a `SharedArrayBuffer`.
- **VU1 worker** (`vu1-worker.ts`, PS2): VU1 and VIF1 run beside the EE, fed through pipes in `SharedArrayBuffer`s, when the page is cross-origin isolated and the machine has four cores or more (D57).
- **Compiling worker** (`warm-worker.ts`, PS2): compiles the EE code that runs most in large functions and has the browser optimise them before the emulation uses them, on machines with four cores or more (D272). In Firefox, VU programs are optimised there too while they already run; VU1's worker has one of its own (D276).

Controllers come from the keyboard and the Gamepad API (`input.ts`, `gamepad.ts`), with a set-up for pads the browser does not know (`gamepad-ui.ts`). Which of the console's two players each device plays as is `seats.ts` (`pads.rs` in the desktop app; D297). The mouse can be the right stick (`mouse.ts`; `mouse.rs` and `mousecapture.cpp` in the desktop app; D262). In a room, everyone runs the game in step: input is delayed by a few frames, measured from the round trips; every 120 frames the machines' checksums are compared, and a member who differs gets the state of the one with the controls (D16, D46).

## The desktop app

One Rust library (`crates/desktop-ffi`) does everything but the interface, which is each system's own; KDE Plasma's is the first (`desktop/kde`, D254). They talk through a small C interface: requests and answers in JSON (`texel_call`), events the other way, and a window to show pictures in (`texel_show`: Wayland or X11).

- **Threads.** The interface's; the console's, which also plays its sound; the drawing thread, which presents to the window with Vulkan; the compilers', in the background; and a few for downloads. Nothing waits for the interface.
- **The PlayStations' compilers are the browser's.** They write WebAssembly modules; `crates/native-jit` translates them with Cranelift and links them into a table. Compiled code reaches the console's memory at 32-bit addresses, as in the browser: the process's heap is a 4 GiB window reserved at the start (D253).
- **The window.** A game has its own, its picture in a child window (`GameView`) the library draws in. The pause menu is drawn over a still of the picture, the child window hidden.
- **Files**, in the XDG directories: `texel/settings.json` in the configuration, memory cards (`cards/ps1/*.mcd`, `cards/ps2/*.ps2`), cartridges' saves (D315), save states and the server session in the data; names, covers, codes, zips' seek indexes and the server's disc blocks in the cache. Cards and states are the formats the web app has.
- **Signed in to a server** (D255), its games, BIOSes, cards and states are listed with the computer's. Its discs are read as they are played, in blocks kept in the cache (40 GB at most), the likely next ones ahead of the game (`stream.rs`): the app learns from the server what earlier plays read next, and tells it what its own do (`reads.rs`, D240, D265). A card is written here before it is sent, and kept until it is.
- **Without the server** (`offline.rs`, D269): games downloaded whole are listed from the server's last answers, and played with the BIOS and cards kept with them. A card written meanwhile is sent later, as a new card if the server's changed too.
- **Diagnostics** (`diagnostics.rs`, D270): the website's kinds of entries, sent only when the server says it records.
- **Rooms** (`crates/player/src/netplay.rs`, `crates/desktop/src/room.rs`): the website's protocol, so that both play in the same room. The session runs in the console's thread and decides which frame runs next, and with whose inputs; `room.rs` holds the connection to the server and knows who is there. Inputs go over the room's WebSocket, or as datagrams where the server has them (D257), and straight to the other members by WebRTC where the server names STUN or TURN servers (`peers.rs`, D263).
- **What the pages say** (`crates/desktop/src/about.rs`, `texel_library::{details,verify,words}`): descriptions, looked up in the background or the server's; dumps compared with Redump when asked (D264).
- **A controller in the menus.** The console's side reads the controllers (SDL) and says "up" or "accept"; the interface finds the nearest control that way by where things are on screen (`padnavigator.cpp`, D258).

## The PlayStation core

`crates/ps1` boots the BIOS shell and commercial games at full speed, with FMVs, CD audio, XA audio and reverb.

| Part | State |
|---|---|
| CPU (R3000A) | Interpreter with load/branch delay slots and exceptions, instruction cache, memory access times, multiply/divide and GTE stalls; compiled to WebAssembly in browsers |
| GTE | All commands, flags and the UNR divider, with command durations |
| GPU | Software rasteriser: polygons, rectangles, lines, textures (4/8/15-bit), semi-transparency, dithering, mask bit, VRAM transfers, 15/24-bit display; internal resolution 1× to 4×, on the GPU through WebGPU or in a draw worker, lowered while emulation lags; precise geometry (no wobbling polygons), perspective-correct textures, widescreen |
| CD-ROM | Commands, data reads, CD-DA playback with auto-pause and reports, XA-ADPCM streaming, the lid (disc changes), LibCrypt subchannel data (from SBI files) |
| MDEC | Decoding to 15/24-bit and monochrome output |
| SPU | 24 ADPCM voices, ADSR, volume sweeps, noise, pitch modulation, reverb, CD audio mixing, IRQ |
| Controllers | DualShock: digital and analog modes, configuration commands, rumble |
| Memory cards | Two slots; the cards are the server's (raw 128 KiB images) |
| Save states | The whole machine, its GPU's and SPU's timing included; exact (a state loaded runs on as the machine did) (D45) |
| Missing | Cycle-accurate timing (DMA and CD-ROM delays are approximate, GPU drawing time is modelled per pixel), SPU Gaussian interpolation, multitap, mouse, light guns, serial port 1, encrypted PBPs |

[docs/ps1-bios.md](docs/ps1-bios.md) describes the BIOS versions and which to use.

## The PlayStation 2 core

`crates/ps2` boots retail BIOSes to their browser, and a disc's game directly (fast boot: EELOAD starts the game's executable, D31). It runs in slices of 512 EE cycles, the IOP and the devices between them (D50). Slices in which nothing happens run in one go, with the same result (D274). Most games play; compared with PCSX2 over several minutes of play, 98 discs differed in timing only.

| Part | State |
|---|---|
| Emotion Engine | MIPS R5900: interpreter with COP0 (exceptions, TLB), the FPU, the MMI SIMD instructions; compiled to WebAssembly in browsers, a block at a time, 64 blocks to a module compiled in the background, or at once when a loop waits for it (D30, D70, D250) |
| Vector units | VU0 (macro mode, as the EE's COP2, and microprograms) and VU1: interpreter with the flags' pipeline, microprograms compiled to WebAssembly (four lanes at once, in its SIMD) (D49), for the sticky flags already set (D275). VU1's work is queued until the EE side needs it, and can run in its own worker (D57) |
| VIF0, VIF1 | UNPACK (all formats, masks, modes), MPG, MSCAL/MSCNT, DIRECT, double buffering |
| GIF | Paths 1 to 3: PACKED, REGLIST and IMAGE; path 3 waits while masked (GIF_MODE, VIF1's MSKPATH3), as GIF_STAT reports (D76) |
| Graphics Synthesizer | Software rasteriser (sprites, triangles, lines, textures in every format, CLUTs, blending, depth and alpha tests, fog), transfers both ways, privileged registers; on the GPU through WebGPU: the software GS records what it is asked, `crates/ps2-gpu` draws it (D25, D28, D29) |
| IPU | MPEG-1/2 decoding (BDEC, IDEC, VDEC, FDEC), colour conversion (CSC, PACK), its DMA channels: movies play (D60) |
| DMA, INTC, timers | The EE's channels (normal, chain, interleave, the memory FIFO: D78), interrupt controller (a vertical blank's interrupt waits for the next read of INTC_STAT, D59), four timers |
| I/O processor | `crates/ps1`'s CPU (compiled to WebAssembly in browsers by its compiler, D108), with its own memory map, interrupts, six timers and DMA; the SIF between it and the EE (D24); a USB host controller (OHCI) with nothing plugged in, for games loading Sony's USB driver (D72); an expansion bay with nothing plugged in (D77) |
| CDVD | N commands (reads of CD and DVD sectors, the end once DMA has the data, D61), S commands (clock, region, EEPROM), disc changes; after a fast boot, the system configuration the browser would have set (D73) |
| SPU2 | Two cores of 24 voices (the PS1's SPU's), sound memory, DMA, reverb (D33) |
| SIO2 | Controllers (DualShock 2, pressure-sensitive buttons included, D71) and memory cards (8 MiB, with ECC; formatted by the server) (D32) |
| Save states | The whole machine, GS memory included (read back from the GPU) (D34) |
| Missing | Pressures in between (a button is pressed fully or not), the DVD player, arcade boards, the hard disk, the EyeToy's camera, cycle-accurate timing. Full speed in a browser takes a fast desktop computer, and a few scenes stay under it there (SSX's race, Colin McRae Rally 2005, Ratchet & Clank 3: 43 to 51 frames a second) |

## The cartridge consoles' cores

`crates/gb`, `crates/gba`, `crates/nes` and `crates/snes` each are a whole console, interpreted, with the chips their cartridges hold. They run at many times full speed, so there is no compiler and nothing to draw on the GPU. What is the same around them is `crates/cartridge`, for the website (`crates/web-cartridge`) and the desktop app alike: the save and the clock, rewind, fast-forward, cheat codes, a room's states, and the other consoles on the cable. Linked consoles run side by side in one machine, and each member of a room runs them all, so that only buttons travel (D311). The Game Boy Advance's wireless adapters are linked the same way: each console has one, and what one sends the others hear a moment later (D330). In a room all run the host's BIOS: the console's own if the host chose it, fetched by the room's code like its game, otherwise Texel's.

| Console | What is there | What is missing |
|---|---|---|
| Game Boy, Game Boy Color | Picture dot by dot, four sound channels, the licensed cartridges' chips and clocks, the camera and the printer, Super Game Boy frames and colours, the link cable and infrared (D303 to D311) | The chips of some unlicensed cartridges |
| Game Boy Advance | The whole console, its own start-up program instead of Nintendo's BIOS, every kind of save, clocks, the tilt, turn, light and rumble cartridges, the link cable between up to four (D313, D321), also with one cartridge for all (D320), the wireless adapter, the e-Reader and its cards, the Game Boy Player's rumble, the console's own BIOS if chosen (D330) | The cycles the picture's own reads of video memory take from the processor; one cartridge for all over the wireless adapter |
| NES, Famicom | Every board of licensed releases and the commonest others, both regions' speeds, two controllers, the light gun (D314) | Keyboards and other peripherals; ROMs without their header |
| Super Nintendo, Super Famicom | Picture by lines, drawn in parts where a game changes it within one; the sound processor in step with the main one to the cycle; the chips of every licensed cartridge; up to five controllers, the mouse, the Super Scope, the Justifier (D332) | The satellite receiver (BS-X) and its memory cards, the Sufami Turbo's small cartridges, the Super Game Boy (the Game Boy's core has its frames and colours); pirated cartridges' protections |

The Super Nintendo's chips (`crates/snes/src/cart`), and what each is made of:

| Chip | How |
|---|---|
| Super FX (1 and 2), SA-1, CX4, S-DD1, SPC7110, OBC1, S-RTC and the SPC7110's clock | Written from public descriptions; nothing else is needed |
| DSP-1, DSP-2 | The chip's processor runs its program when the library has it; otherwise a version written from public descriptions |
| DSP-3, DSP-4, ST010, ST011 (the same processor), ST018 (an ARM) | The chip's processor, with its program from the library: without it, the game says what is missing |

Determinism matters throughout: save states, netplay and the compilers' checks (a compiled and an interpreted machine must reach the same state) need a run to go the same way each time. VU1's worker syncs at points that depend on the EE's side only, so a machine with the worker and one without go the same way (D57).

## The Nintendo 64 core

`crates/n64` is played like a cartridge (`crates/cartridge`: saves, rewind, codes, states), but is as heavy as a PlayStation 2 in places, and built like one: compilers, and drawing in a worker of its own (D334).

- **Start-up.** What the console's own start-up leaves behind (registers, memory size, the cartridge chip's seed) is put in place, and the cartridge's first 4 KB run on the RSP's memory as on the console. No Nintendo file is used.
- **Time.** An instruction of the VR4300 takes 2 of its cycles on average, whichever it is; the RSP, an instruction a cycle of its clock; both run in slices up to the next event (the picture's lines, transfers, the timer). Caches are not modelled.
- **Compilers** (`jit`). The processor's code and the RSP's are made into WebAssembly as they run, and into machine code natively by `crates/native-jit`. The interpreters stay the reference: compiled code does the same, cycle for cycle, so a console runs the same with its code compiled or not. Random programs check it (`crates/native-jit/tests/n64.rs`).
- **RSP.** Run as the processor it is, each game's own microcode with it; there are no substitutes for particular microcodes.
- **RDP** (`rdp`). The software one draws every mode: one and two cycles, copy, fill, the texture filters and formats, coverage, depth with its slopes, dithering. `crates/n64-gpu` draws the same bits in a compute shader, batch by batch in tiles of 8×8 pixels; what cannot be drawn by independent pixels goes to the software one.
- **Drawing elsewhere** (`away`). What draws has a copy of the console's memory, and is sent the commands with the pages they need. When the processor reads what was drawn, it waits for that page: the console finds in its memory what it would if all were drawn at once, whatever draws and however long it takes. That is what lets a room's members each draw with the GPU or without.
- **Picture** (`scan`). The video interface's smoothing, divots and scaling are done on the CPU from the drawn memory. There is no upscaling.
- **Saves.** The kind is told by a table by game (`games.rs`) and, for games it does not know, by what the game does. A cartridge's save is followed in the same file by the Controller Paks the game used.
- **Rooms** run in step with a delay on the buttons, without rollback (as the PlayStation 2): a state is 8 MB and a frame too long to run several times over.
- **Missing.** The 64DD; the microphone (VRU) and the mouse; upscaling; the exact timing of caches and memory, and so of a few timing tests (`crates/n64/tests/roms/results.txt`).

`cargo test -p texel-n64 --test roms` runs public test programs ([PeterLemon/N64](https://github.com/PeterLemon/N64)) and compares what they show with `results.txt`; `TEXEL_N64_PICTURES=folder` writes their pictures. `cargo run --release -p texel-native-jit --example run-n64 -- GAME.zip --frames 3000 --shots 500 --random 5 --out FOLDER` plays a game with random buttons and takes pictures (`--gpu`: on the graphics card; `--interpret`; `--press FRAME:BUTTONS`, `--code`, `--transfer ROM SAVE`).

## Development

`nix develop` gives the toolchain: Rust (with the wasm32 target), wasm-bindgen, binaryen, Node.js, pnpm, chdman, and (on Linux) the Vulkan loader. CI runs `cargo fmt --check`, `cargo clippy -D warnings` (natively and for wasm32), `cargo test`, `yamllint --strict`, the web app's build and type check, a smoke test of the container image, and the desktop app's package on x86_64 and aarch64. Once all of it has passed, master and version tags are published: the image, and the desktop app's closures (D256, D259).

The crates that need SDL 3 (`player`, `desktop`, `desktop-ffi`) are left out of plain `cargo` commands. `nix develop .#desktop` has what they and the interface are built with:

```sh
nix develop .#desktop
cargo test --workspace
cmake -S desktop/kde -B target/kde -G Ninja && cmake --build target/kde
target/kde/bin/texel-desktop
```

`TEXEL_LOG` sets what the library logs (`debug`), `QT_LOGGING_RULES="texel.*.debug=true"` what the interface does.

Running the server and the web app locally is described in the README (Building from source). With the server on port 8080, `pnpm dev` (in `frontend`) serves the web app with Vite, proxying `/api`.

### The PlayStation without a browser

```sh
cargo run --release -p texel-ps1 --example headless -- BIOS [DISC.cue] [FRAMES] [OUT_DIR]
PRESS="1900:cross,2300:start" cargo run --release -p texel-ps1 --example headless -- …
```

It writes a PPM screenshot every 60 frames and prints the machine state. More environment variables: `SCALE=2` (internal resolution), `SWAP=1900:1960` (open the lid at a frame, close it again at another), `STATE=3000:3300` (save a state at a frame, load it at another: checks that states are exact), `CDLOG=1` (the CD-ROM's commands and the XA sectors played, with the SPU's volumes).

The scaled drawing on the GPU is checked against the software, which it must match pixel for pixel: `cargo run --release -p texel-ps1-gpu --example compare-ps1 -- BIOS DISC.cue [FRAMES] [SCALE] [OUT_DIR]` runs a game twice in step and compares the displayed pictures every second (`GPU_ONLY=1`: the GPU alone, to measure it; `PRESS` as above). The CPU's compiler is checked in WebAssembly: `node scripts/check-ps1-compiler.mjs BIOS DISC.cue [SECONDS]` (in `frontend`, after `pnpm run wasm`) runs a game compiled and interpreted, and fails unless both machines are in the same state every second.

### The PlayStation 2 without a browser

```sh
cargo run --release -p texel-ps2 --example boot -- PS2-BIOS [SECONDS]
```

It prints what the BIOS kernel writes to its debug port (its start-up log) and what the IOP's modules print (their `printf`, which retail consoles send nowhere), then where the CPUs are, what they wait for, the traffic between them, and what they used that is not emulated. Environment variables:

| Variable | |
|---|---|
| `DISC=image.iso` (or a raw `.bin`, or a zip holding one, unpacked in memory) | Puts a disc in the drive and boots its game directly (`OSD=1`: through the browser instead) |
| `MC1=card.ps2`, `MC2=…` | Memory cards (created unformatted if missing, saved at the end) |
| `LOAD=state`, `SAVE=state` | Start from a save state; save one at the end |
| `PRESS="16:cross,20.5:start"` | Hold buttons for 0.2 s from a time (seconds of console time) |
| `SHOTS=dir` | The displayed frame every second (PPM) |
| `NOGFX=1` | Draw nothing, nor write GS memory (faster: `TEXDUMP` and the like then show nothing) |
| `VU1THREAD=1` | VU1 in a thread of its own |
| `WAV=out.wav` | The sound |
| `DUMP=1` | The busy loops' instructions and the EE's registers |
| `EXC=1`, `EEREGS=1`, `IOPREGS=1`, `TLB=1` | The EE's last exceptions and system calls; registers; the TLB |
| `SYSCALLS=1` | Every EE system call of the run, by number and address: how many, the last `a0`, how long ago the last was |
| `IOPCALLS=1` | Every call the IOP's modules make through their linked imports, by library, function number and caller: how many, the last `a0`, how long ago |
| `IOPTRACE=from,to` (hex) | With `IOPCALLS`: the last 20000 calls from callers in that range, in order, with `a0`, `a1` and `sp` (which tells the IOP's threads apart) |
| `IOPPCS=1` | With `IOPCALLS`: the IOP's instructions run over the run, by 256-byte page (the runner always prints how busy the IOP was: its idle loop's time passes without running it) |
| `TIMERLOG=1` | The IOP timers' register writes, the last ones, with the count then; for timers other than 4, the interrupts they raise (`FF`, with INTC's mask) and changes of timer 5's mask bit (`FE`) |
| `ARGLOG=hex` | Each (`ra`, `a0`-`a3`) an EE instruction ran with, and how often (a function's callers and arguments) |
| `TEXSNAP=TEX0` (hex) | That texture as the first draw with it samples it (level 0, CLUT applied): `texsnap.ppm`, and its alpha `texsnap_alpha.pgm` |
| `NOSAMPLE=1` | Skips the samples of where the CPUs spend their time at the end (they run each CPU alone, without timers): memory dumps then show the state the run ended in |
| `IOPRAM=path` | The IOP's memory at the end, saved there |
| `EERAM=path` | The EE's memory at the end, saved there |
| `PADLOG=1` | The controllers' commands other than polls (the first 500), with their replies |
| `BREAKRAM=path` | With `BREAK`: the EE's memory when that instruction first runs, saved there |
| `EIELOG=1` | Each change of Status.EIE (by MTC0, EI or DI), and the instruction making it |
| (IPU) | When the IPU waits at the end: the command, its FIFO counts and the IPU's two DMA channels |
| `PCCOUNT=path` | How many times each EE instruction ran (interpreter), saved there |
| `PROBE=x,y` | The triangles, sprites and points the software GS drew over that pixel (window coordinates): vertices (x, y, z, RGBA, fog), PRIM, TEX0, FRAME, ALPHA, TEST, FOGCOL |
| `KICKJUMP=hex` | With `DRAWS`: shows (as bad packets) VU1 packets where a vertex is further than that (12.4 fixed point) from the one before it |
| `ADDRWATCH=from,to` (hex) | The EE instructions (or DMA channels, `DA00000n`) storing into that range |
| `READWATCH=hex` | The EE's 32-bit loads of that address, by instruction: how many, the last value, the bits ever set |
| `SPU2=1` | The SPU2's cores at the end (ATTR, IRQA, ENDX, STATX) and their playing voices |
| `GSREG=hex` | The values written to that GS register, how many times each, in the order first seen |
| `GIFTAGS=1` | The GIF tags seen, by path (without their loop count), how many times each |
| `VU1MEM=from,to` (hex, quadwords) | VU1's data memory there, at the end |
| `TRACEMEM=from,to` (hex, quadwords) | With `PROG`: VU1's data memory there as each traced run starts |
| `PACKETS=1`, `TAGS=1` | The SIF's commands and DMA tags |
| `CODE=start,end`, `IOPFIND=imm` | EE memory (hex); IOP loads and stores with that offset |
| `CDVDCMDS=1`, `CARDLOG=1`, `SIO2TRACE=1`, `USBLOG=1` | The drive's commands; the cards'; SIO2's registers; the USB controller's first accesses |
| `DRAWS=frames` | What the GS was asked to draw over that many more frames, and the writes of FRAME, XYOFFSET, TEX0 and TEX2 by GIF path |
| `PROG=hex`, `FINDXY=x,y` | VU1's runs from there; which GIF path sent a vertex |
| `VIFWATCH=from,to` | VIF1's UNPACKs writing VU1 memory there (quadwords, hex), their vectors, and the programs started |
| `CDVDREADS=1` | Every drive command, in order with the drive's DMA, the SIF0 transfers, the SPU2's DMA and its cores' ADMAS writes (after a state loads too) |
| `IPUTRACE=path`, `IPUWATCH=hex,…` | The IPU's input stream (`path.bin`), its commands with their bits and frames (`path.txt`), and channel 4's sources, tags, starts and stops, with the IPU's commands, each with the EE instruction that wrote it (`path.src`), and the writes to those lines of 64 bytes |
| `TRANSFERS=1`, `DRAWSTATE=1` (with `DRAWS`) | The GS's transfers from the start, in order (destination, format, size, how much data was not zero, its EE address); the draws by state (kind, TEX0, TEX1, ALPHA, TEST, FRAME), with their first vertices |
| `VALUEWATCH=hex` | The EE instructions storing that 32-bit value, and where |
| `BREAK=pc`, `BREAKIF=reg=hex` | The EE's registers the first time it reaches that instruction (when that register holds that value) |
| `TAGWATCH=ch,from,to` (hex) | The chain tags that DMA channel reads in that range, or that point into it |
| `FIND=imm` (hex) | Loads, stores, LUI, ADDIU and ORI with that immediate, in all of EE RAM |
| `TEXDUMP=TEX0` (hex) | That texture as it is in GS memory, at the end (`texture.pgm`: indices; `texture.ppm`: colours), and its first texels' raw values |

The GS on the GPU (`crates/ps2-gpu`, with wgpu: Vulkan, Metal or DirectX 12 natively, WebGPU in browsers) is checked against the software GS: `cargo run --release -p texel-ps2-gpu --example compare-ps2 -- PS2-BIOS [SECONDS] [OUT_DIR]` boots a BIOS with both and prints, every second, how many GS memory words differ (`PAGES=1`: by page), writing both displayed frames (`GPU_ONLY=1`: the GPU alone, to measure it; it takes `DISC`, `MC1` and `PRESS` too). It is a rasteriser in compute shaders: a batch of primitives is one dispatch over the 64×32 tiles they touch, each 8×8 group first marks which pixels each primitive covers, then each pixel shades those that cover it, in order (D249). Its tests (`cargo test -p texel-ps2-gpu`) draw with both and compare the whole GS memory; without a GPU, they pass and say so.

The Game Boys' core (`crates/gb`) is checked with public test ROMs, those of [game-boy-test-roms](https://github.com/c-sp/game-boy-test-roms) whose licences allow keeping them here (`crates/gb/tests/roms/roms.zip`): `cargo test -p texel-gb --test roms -- --nocapture`. With `TEXEL_GB_TESTS=folder`, the whole collection unpacked, Blargg's run too. For a new release, raise `version.txt` (Renovate proposes it) and run `python3 crates/gb/tests/roms/update.py`. Any result other than `failing.txt`'s fails the test. `TEXEL_GB_ONLY=part,part` runs those with such names, `TEXEL_GB_PICTURES=folder` keeps the pictures of those that fail, beside the ones expected. `cargo run --release -p texel-gb --example survey -- SECONDS FOLDER ROM...` runs games, pressing Start and A now and then, and tells which lock up, stay blank or silent.

The Game Boy Advance's and the NES's are checked the same way (`cargo test -p texel-gba --test roms`, `-p texel-nes`), with ROMs kept in their `tests/roms` and a `failing.txt` each; `TEXEL_GBA_ONLY`, `TEXEL_GBA_PICTURES` (and `TEXEL_GBA_BIOS=file`, to run them with the console's BIOS), `TEXEL_NES_ONLY` and `TEXEL_NES_PICTURES` are as above, and `TEXEL_NES_TESTS=folder` adds the larger collections. The Super Nintendo's too (`-p texel-snes --test roms`; `TEXEL_SNES_ONLY`, `TEXEL_SNES_PICTURES`; `TEXEL_SNES_TESTS=folder` adds the programs of [PeterLemon/SNES](https://github.com/PeterLemon/SNES), compared with their authors' pictures), and both its processors instruction by instruction against recordings (`crates/snes/tests/steps`, whose `update.py` makes a shorter archive of them). Each has the `survey` example; the Game Boy Advance also has `play`, which plays a ROM by a script of buttons, with a save or cheat codes, and takes pictures: `cargo run --release -p texel-gba --example play -- GAME.zip OUT "900 START 120 A 300 !"`.

The compilers and VU1's worker are checked in WebAssembly with Node.js (in `frontend`, after `pnpm run wasm`), each failing unless both machines reach the same state every second:

```sh
node scripts/check-ps1-compiler.mjs BIOS DISC.cue [SECONDS]              # the PlayStation's CPU compiled and interpreted
node scripts/check-ps1-lockstep.mjs BIOS DISC.cue [CYCLES]               # the same, in step: where they part, if they do
node scripts/check-ps2-compiler.mjs PS2-BIOS [SECONDS] [DISC.iso STATE]   # the EE's code compiled and interpreted
node scripts/check-ps2-vu.mjs PS2-BIOS DISC.iso STATE [SECONDS]          # the VUs' microprograms compiled and interpreted
node scripts/check-ps2-vu1-worker.mjs PS2-BIOS SECONDS DISC.iso STATE      # VU1 inline and in a worker
```

### Tests on real files

Some tests need files that cannot be in the repository; they are ignored unless asked for: `TEXEL_ZIP=game.zip TEXEL_ZIP_IMAGE=game.iso cargo test -p texel-server -- --ignored real_zip` checks the zip reader against the image itself.
