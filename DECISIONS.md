# Design decisions

Decisions taken while building Texel, with their rationale. Each can be revisited; the "Revisit when" notes say what would change the answer.

## D1. Rust core compiled to WebAssembly, in a worker

The PlayStation (33.8688 MHz R3000A, fixed-function GPU) is well within reach of an interpreter: the core runs at about 400 fps natively and at full speed in the browser. Rust gives predictable performance without GC pauses, native unit tests and a headless runner, and small WebAssembly output (~140 KiB) through `wasm-bindgen`, with no Emscripten runtime. The core runs in a dedicated worker, so emulation never blocks the page.

*Revisit when* a JIT/recompiler becomes necessary (it should not be for this console).

## D2. Discs are streamed, not downloaded

Disc images are up to 700 MB. The core reads sectors on demand through a synchronous callback; the worker implements it with synchronous `XMLHttpRequest` and `Range` headers (allowed in workers), and the core caches 256 KiB chunks (32 MiB in total). Reads happen in the middle of an instruction, so an asynchronous API would need the core to suspend; synchronous reads keep it simple, and the CD-ROM's own seek and read delays hide the latency on a local network.

*Revisit when* playing over high-latency links: prefetching ahead of the read position, or `Atomics.wait` on a shared buffer filled by another worker.

## D3. Audio paces emulation

The worker runs frames while the audio ring buffer (a `SharedArrayBuffer` read by an `AudioWorklet`) holds less than ~70 ms. The audio clock then drives emulation speed, so there is neither drift nor crackling, whatever the display refresh rate. Without audio (no cross-origin isolation), frames are paced by the clock.

This requires cross-origin isolation (`COOP`/`COEP`), which the server sends on every response. The browser therefore cannot load third-party resources: artwork is proxied and cached by the server (which is also better for privacy).

## D4. A software rasteriser, with an optional scaled copy of VRAM

The GPU renders into an emulated 1024×512 VRAM, as the hardware does. This is exact by construction (VRAM reads by games, framebuffer effects) and simple. Edge functions with a top-left fill rule, 16.16 fixed-point attribute planes, the 4×4 dither matrix, texture windows and the four semi-transparency modes match the hardware closely.

Higher internal resolutions (2× to 4×) draw every primitive twice: into the native VRAM, which stays exact for VRAM reads, textures and save states, and into a scaled copy, which the display shows. Textures are always read from the native VRAM; dithering follows native pixels; lines keep their native thickness. 24-bit pictures (FMVs) only exist natively. The cost is the extra fill: 2× is cheap, 4× needs a fast machine.

The worker scales frames to the canvas' size on screen itself (nearest-neighbour, or bilinear with "Smooth"): CSS `image-rendering` is not reliably applied to canvases drawn from a worker.

*Revisit when* a WebGPU renderer is worth it (much higher resolutions, texture filtering).

## D5. Timing: approximate, but modelled where it matters

- Instructions take one cycle, plus their instruction fetch: through an emulated 4 KiB instruction cache (one cycle on a hit, a line fill on a miss) when the address is cached, else at the RAM, BIOS ROM or I/O access time.
- Loads cost the access time of their region; multiplications (6, 9 or 13 cycles by operand size), divisions (36) and GTE commands (their documented durations) stall the CPU only when their result is read too early.
- DMA transfers complete at once but stop the CPU for as long as they take.
- Peripherals catch up with the CPU on every I/O access, so that polled timers and status registers read exact values, and otherwise when the next of them has something to do (D63).
- GPU drawing takes time: one GPU cycle per pixel, plus one for texturing and one for semi-transparency, two per pixel for VRAM copies, half for fills, plus a setup cost per primitive (counted on the native VRAM, so the internal resolution does not change it). The CPU waits for it, as it does on hardware when it sends commands faster than the GPU draws (DMA transfers halt it). Games keep their frame rates (Gran Turismo races at 25 page flips per second, its menus at 50; Rayman's FMVs at about 17), and software that draws as fast as it can no longer redraws many times per frame.
- CD-ROM response delays and DMA timing in detail are approximations.

The core runs at about 260 to 340 frames per second natively, depending on the game.

## D6. One shared disc crate

CUE parsing, the sector layout (pregaps, multi-file images, ISO presented as Mode 2 Form 1) and ISO 9660 live in `texel-disc`, used by both the core and the server: the server reads `SYSTEM.CNF` with the very code the emulator boots with.

## D7. Identification and verification: Redump, through two DATs

- libretro's Redump-derived DAT maps serials (from `SYSTEM.CNF`) to Redump names: identification is instant, without hashing.
- Redump's own DAT lists every track's size and SHA-1: games are matched by track sizes when they have no serial, and verified in the background by hashing (cached by path, size and modification time).
- Redump's BIOS DAT identifies BIOS dumps; it has not changed since 2016, so it is pinned by SHA-256.

Names follow Redump, which is also how libretro-thumbnails names its artwork, so artwork lookups need no fuzzy matching.

## D8. Game details from Wikipedia and Wikidata; IGDB optional

Descriptions come from the English Wikipedia article (searched by title, accepted only when its short description says it is a video game and not a series, preferring articles that mention the PlayStation), and genres, companies, modes and the release date from its Wikidata item, which must list the PlayStation (Q10677) among its platforms when it lists any. Neither needs an account. IGDB needs Twitch client credentials, so it is optional: it fills what Wikipedia and Wikidata lack.

Redump's titles are not quite the articles': "Crash Bandicoot 3 - Warped" (Redump writes colons as " - ") is "Crash Bandicoot: Warped", "Dragon Ball - Final Bout" is "Dragon Ball GT: Final Bout", "Disney's Tarzan" is "Tarzan (1999 video game)". An article is accepted when the words its title (without its "(video game)" qualifier, accents folded) and the game's share make at least three quarters of all their words, the game's title being also tried without a leading possessive brand ("Disney's"); an article with a number the game's title lacks is a sequel, and refused. Enough for these, not for "Crash Bandicoot" against "Crash Bandicoot 3 - Warped" or "Destruction Derby" against "Destruction Derby 2". The title itself, with its colon back and in title case ("Disney's Action Game Featuring Hercules"), is also tried as a page name, which follows Wikipedia's redirects; an article reached that way is accepted whatever its title, as the redirect says it is the same game ("Spyro 2: Gateway to Glimmer", the European title, leads to "Spyro 2: Ripto's Rage!"). Releases of a single non-English country (France, Germany...) without English have their local title in Redump ("Nickelodeon Les Razmoket a Paris - Le Film"): when English Wikipedia has nothing, that country's Wikipedia is searched, and its article's Wikidata item leads to the English article (or the local one is used).

A game without an article may still have a Wikidata item ("Disney's The Little Mermaid II" only has a Russian article): it is then searched there by label and alias, and gives the details, without a summary. Wikidata items are sometimes incomplete (no developer or publisher for Men in Black): what they lack is read from the English article's infobox, where links and list templates are unwrapped, regional release templates read for their values, and only the PlayStation's entries kept when entries are marked by platform ("The Collective (PS1)").

When all that fails (a title several games share: Redump's "Bomberman (Europe)" is Bomberman Party Edition, which nothing in Wikipedia or Wikidata links to that name), a YAML file next to the game's image says where to look: a Wikipedia article (title or URL, any language), a Wikidata item, an IGDB slug, and other links. The Wikipedia and Wikidata pages replace the search, and their item's platforms are not checked (they were chosen); other sites (Eurogamer, IGN) have no open API and are only linked to, not read. The file is parsed strictly (unknown keys are refused, with serde-saphyr, as serde_yaml is unmaintained), and its content is part of the cache key of the game's details, so an edit takes effect at the next scan.

The file may also be named after the disc's serial (`SLES-01893.yaml`, or `SLES_018.93.yaml` as the disc writes it, any case), anywhere in its console's game directories: a library whose files are not the user's to add to (games straight from a download folder, zipped ones) can keep its notes apart, in one place, and a file follows the disc wherever its image moves. The serial is known from the scan (SYSTEM.CNF), before any hashing. A file next to the image comes first, as the more specific one; two for one serial, the first by path, with a warning. A serial is shared by a disc's revisions, which are the same game: its pointers serve them all.

Artwork comes from libretro-thumbnails, which stores some images as git symbolic links (the discs of a multi-disc game point to one cover): GitHub serves those as the target's name, which the server follows.

Details are cached for 30 days (a lookup that found nothing, for a day) and prefetched in the background, a game every 3 seconds, so the game list shows them without waiting for third parties. Wikimedia rate-limits bursts: an error (a 429, say) fails the lookup, which is then neither cached nor shown and is tried again, rather than recorded as "nothing found". A short description is accepted as a game's when it names a video game, or any "… game" ("1999 action role-playing game") but a board, card or tabletop game, a game show or a series. Wikidata rate-limits: when its part fails, the rest is shown but not cached, so that the next request tries again.

## D9. Saves live in a database; caches on disk

Memory cards, save states, the BIOS of each game and the verification hashes are kept in MariaDB (or MySQL), through sqlx: atomic writes, backups with the cluster's other databases, and no writable volume to keep. The server applies its migrations (`crates/server/migrations/`, embedded in the binary) at startup, after waiting up to a minute for the database, and reports unready while it is unreachable. Caches (DATs, artwork, game details) can all be fetched again: they stay in the state directory, an `emptyDir` in Kubernetes. The migrations were reset to a single one before the first deployment (D44): there is no older layout to import.

Each game gets its own two cards (raw 128 KiB images, compatible with other emulators), so saves follow the user across browsers and devices, and one game cannot fill another's card. Saves are keyed by the disc's serial (from `SYSTEM.CNF`), not by its file: converting a game to another image format, or replacing a dump with another (an EDC variant, a revision), keeps them. The discs of a multi-disc game keep their cards (and BIOS choice) with the first disc's serial, so they share them; each disc keeps its own save states. Discs without a serial fall back to their file (`file-<id>`). Two library entries with the same serial (a translation patch, say) share their saves. The worker uploads a card when the game wrote to it (checked every ~2 s, and on pause and exit). There are no user accounts: one deployment is one player's library.

Save states serialise the whole machine with serde and postcard (CPU, RAM, VRAM, sound RAM, every peripheral), behind a format version and a fingerprint of the BIOS: a state only loads with the same BIOS and format. So the BIOS a state was saved with is recorded with it, and the player disables loading it under another. Each game also remembers the BIOS it was last started with (else its latest state's), which its page preselects. The disc and the memory cards are not in states: loading a state keeps the cards as they are, as on a real console. States (~3.4 MB, ~0.6 MB once gzipped by the browser) and their screenshots are stored per disc, in four slots.

*Revisit when* several people share a deployment: per-user saves behind the ingress' identity header.

## D10. No authentication in the server (superseded by D44)

The deployment is private and sits behind an authenticating ingress, which is better at it (OIDC, SSO). The server serves copyrighted material to whoever reaches it, which the README and the manifest state.

## D11. Compressed images are decompressed by the server

CHD (through the `chd` crate) and PBP (read directly: blocks of 16 raw sectors, deflated) are turned into virtual BIN files and a generated CUE sheet. The browser sees every format the same way, and stays small: no decompressors in the WebAssembly module. The server keeps a few containers open, with their last decompressed hunk or block. Encrypted PBPs (from the PlayStation Store) are refused (D191).

## D12. Discs are changed through the lid

Changing discs opens the emulated lid (the drive reports it, reads fail), waits 1.5 s, then closes it on the new disc, as a person would. Games only expect this when they ask for another disc: opening the lid while a game streams from the disc may crash it, as it could on a console.

## D13. Region-free BIOS and the drive's region

On a console, the CD drive reports the disc's region and the BIOS refuses discs of other regions. Here, the drive reports the BIOS's region, so that more combinations boot: North American BIOSes boot European discs. Japanese BIOSes still refuse European discs: they also check the licence text on the disc. With a region-free BIOS (the PSP's PS1 emulator, recognised by its fingerprint, or OpenBIOS, recognised by its name in the ROM), the drive reports the disc's real region, read from its licence sector, as it would on hardware, for games that check it.

## D14. OpenBIOS and zero-block DMA

OpenBIOS starts block-mode DMA transfers with a block count of 0, meaning none, as PCSX-Redux (which it is developed with) treats them. Treating 0 as 65536 blocks, as for the block size, sent unrelated memory to the GPU. DMA block counts of 0 now transfer nothing. Before GPU drawing time was emulated (see D5), OpenBIOS's boot animation redrew about seven times per displayed frame, and ran at a quarter of the usual speed.

## D15. Gamepad layouts

Browsers report a gamepad's buttons in the W3C "standard" layout (Cross, Circle, Square, Triangle, then shoulders...) only for the models they know: they say so with `mapping === "standard"`. Other pads report buttons and axes in their own order, often with the D-pad as a single "hat" axis taking one value per direction. For those, the player toolbar shows "Set up gamepad", which records each control as the user presses it: a button, an axis pushed to ±1 (triggers), or an exact axis value (hat D-pads), then each stick axis and its direction. Layouts are kept in `localStorage`, per gamepad id (the model, as the browser names it), so they apply to every game but only in that browser. Game input is ignored while the dialog is open. A skipped control is left unbound.

## D16. Netplay: lockstep rooms, relayed by the server

Two ways to share a game exist: one browser runs it and streams video to the others, or everyone runs it and exchanges input (lockstep). Lockstep was chosen: everyone gets full-quality video and audio, and the network carries a few bytes per frame and member. It relies on the emulator being deterministic, which save states already showed: from the same state with the same input, two runs produce identical frames. Nothing in the core depends on wall-clock time, and the internal resolution only changes what is drawn, not the emulated timing, so each member may choose their own.

- Transport: a WebSocket from each emulator worker to the server, which gathers the members of a room (up to 8) under a 6-character code and routes their messages, to everyone or to one member, without reading the game's. Friends reach the same protected server anyway, so this needs no NAT traversal or relay server of its own. The server also keeps the room's names and chat (the last 100 lines, for newcomers) and answers pings, so that each member knows its round trip to it.
- Each member sends its input for frame f + its delay before running frame f. A frame runs once the host's input for it is known, as it carries who owns each controller, and the input of every owner: those who only watch never hold anyone up. Each member's delay covers the trip of its input through the server to the slowest other member (half of both round trips, in frames, plus one), and is adjusted every 2 seconds. Rollback (running ahead, then replaying on late input) was not done: it needs the emulator to run several times faster than real time.
- A controller has a list of owners, whose inputs are combined: several members can share one, for one-player games. Member ids are never reused in a room: when a member leaves, every member has received the same inputs from them, and their controllers go idle.
- A member joining asks the host for its state: it gets the machine's state, the memory cards and the inputs known for the frames ahead. A member far behind (its tab was hidden) asks again; one a little behind runs frames faster to catch up.
- Desyncs are detected every 120 frames by comparing a checksum of the serialised state with the one of the member with the controls (the host if it has one, else the owner of the first controller, then of the second). A member whose checksum differs asks it for its state, and replays from its input history the frames it already ran past it. There is no protection against a member sending false input or state: rooms are for friends.
- The split screen is applied when drawing, by each member's browser: it is not part of the game, so it cannot desynchronise it, and like the rest it trusts the members.
- Rooms live in the server's memory, and close when their host leaves. A browser sends something every second; a socket silent for 30 seconds is closed, as pages frozen in the back/forward cache can keep theirs open.

## D17. Audio waits for a click, the game does not

Browsers start audio only once the page has been clicked or a key pressed. The player used to wait for it before starting the game, which never happened on a page opened from a link (a netplay invitation, with a saved name, joins without a click). Now the game starts at once, paced by a timer, and switches to the audio clock (see D3) once the first click or key press lets the audio play.

## D18. DMA interrupts: the master flag, also on DICR writes

(D243 corrects this: the flags of all channels count, enabled or not.) The DMA interrupt (IRQ3) is raised when DICR's master flag (bit 31) goes from 0 to 1, and that flag only counts the flags of enabled channels. It rises when a transfer ends, but also when a write to DICR enables a channel whose flag is still set: both raise the interrupt. The second case matters at boot. The BIOS's CD-DMA handler takes every DMA interrupt as the CD's, so when one comes from a GPU transfer during the boot animation, the GPU's flag is left set. Games disable every channel at startup (DICR = 0, which does not acknowledge), then enable the ones they use: the master flag rises, their handler acknowledges the old flag, and later transfers raise the interrupt again. Raising it only when transfers ended left that flag up for good, so that no DMA interrupt was raised again; games whose movie player waits for its DMA callbacks (Disney's Tarzan, with any BIOS) stopped at their first movie.

## D19. LibCrypt: SBI files, and the CPU's debug registers

LibCrypt (European discs, from 1999) reads, with GetlocP, the subchannel Q data of 32 sectors that were corrupted on purpose when the disc was pressed; a copy reports their positions correctly, and the game refuses to go on (Disney's Tarzan stops at its copyright screen) or misbehaves later. CUE/BIN and CHD images do not keep subchannel data, so Redump publishes it for each protected disc as an SBI file: the disc crate reads it, and the CD-ROM controller answers GetlocP from it for the sectors it lists (since D205: with the position before, as a drive ignores their wrong checksums). SBI files sit next to the image they belong to, named like it, or in a shared directory (D53); the server serves them with the disc, and verify.py checks their format (Redump's DATs do not list them).

LibCrypt also keeps its state in the CPU's debug registers (COP0 BPC and BDAM: a pointer to its table of sectors, and the key it builds): they now keep what is written, though their breakpoints are not emulated. They are saved after the rest of save states (format 3; format 2 states load with them at zero).

## D20. One library directory per console

The library has a directory per console (`ps1/`, and `ps2/` for later), each with `bios/` and `games/`; each of the four can also be set apart (`TEXEL_PS1_BIOS`...), to keep games on another volume. Inside the server, files keep their paths relative to their kind of directory (`games/SLES-00049/disc.chd`, `bios/original/scph1002.bin`), whatever directory that is: game ids and verification hashes are keyed by them, so moving the library changes neither. The PlayStation 2 directories are only reported at startup until it is emulated; each console's helper scripts (verify.py, fetch-openbios.sh) live next to its directories and find them relative to themselves.

## D21. Not emulated yet

Cycle-accurate DMA, GPU and CD-ROM timing (GPU drawing time is modelled per pixel, not per cycle), SPU Gaussian interpolation, multitap, mouse, light guns, serial port 1 and encrypted PBPs.

## D22. One emulator crate per console

The PlayStation emulator lives in `crates/ps1` (`texel-ps1`), formerly `crates/core`: a PlayStation 2 emulator will be a separate crate, `crates/ps2`, beside it, rather than a mode of the same core. The two machines share almost nothing at the hardware level (the PS2's IOP is a PS1, but runs alongside an Emotion Engine, a VU pair and the GS), and keeping them apart keeps each WebAssembly build small. What they do share stays in common crates: `texel-disc` reads both consoles' CD images (and will read DVD images), and the server's library, metadata and database are console-agnostic apart from the paths they are given.

The library already scans both consoles: PS2 games and BIOSes are listed under paths starting with `ps2/` (PS1 paths keep their bare `games/` and `bios/`, so ids and hashes do not change), a disc is told apart by its `SYSTEM.CNF` (`BOOT2` on the PS2), DVD images are read as plain or CHD ISOs, and PS2 BIOSes are identified by the `ROMVER` file of their ROM directory. Each console has its own DATs (Redump's games and BIOSes, libretro's serials) and thumbnails, so PS2 games are named, verified and illustrated like PS1 ones; they show as not playable until their emulator exists.

## D23. The PlayStation 2's main CPU, first

The PS2 emulator starts with the Emotion Engine's CPU (the R5900: MIPS III and parts of MIPS IV, 128-bit registers, multimedia instructions), its coprocessors (COP0, the FPU; VU0 register transfers only), and the hardware the BIOS kernel sets up before anything else: the interrupt controller, the timers, the RDRAM controller, and the GS's privileged registers. It is an interpreter, like the PS1's. That is enough for the BIOS kernel to start, print its start-up log ("# Initialize GS ... # Initialize Done.") on its debug port, and wait for the IOP over the SIF: the next steps are the GS with its DMA paths, then the IOP (a PS1 CPU, which may reuse `texel-ps1`).

Addresses go through the TLB, as on the console: kseg0 and kseg1 are fixed windows on physical memory, and everything else is mapped by the 48 entries the kernel writes (the scratchpad included: an entry with its S bit maps all 16 KiB of it, whatever its page size). Misses, invalid entries and writes to read-only pages raise the exceptions the kernel handles. So that this costs nothing per access, the entries are expanded into a table with one word per 4 KiB page, rebuilt when an entry is written or the address space ID changes; translating is one table read.

One shortcut remains, until something needs more: each instruction takes one cycle, and there are no caches. Rough costs for slow instructions, and a scheduler that keeps the EE, the VUs, the GS and the IOP in step, come with the IOP; caches only for the few games known to need them.

Speed is the open question. The interpreter runs at about 180 to 200 million instructions per second natively here, below the EE's 294.9 MHz, before the VUs, the GS and the IOP add their share; WebAssembly is slower still. Full speed in the browser will take compiling EE code to WebAssembly at run time (a recompiler), and may remain out of reach for demanding games.

## D24. The IOP: the PlayStation's CPU, shared

The IOP is the PlayStation's R3000A, so it runs on `texel-ps1`'s CPU: that CPU is generic over a small bus trait (`CpuBus`: fetches, loads and stores, the cache switch, the interrupt line), and has a configurable processor ID, which is how the BIOS tells the IOP (0x1F, as PCSX2 has it) from the EE. The PlayStation keeps its own bus unchanged. The IOP's memory map, interrupt controller, six timers and DMA registers are `texel-ps2`'s, in `iop.rs`; it runs at an eighth of the EE's clock, interleaved with it every 32 EE instructions.

The SIF connects the two: shared mailbox and flag registers, and two FIFOs fed and drained by DMA (EE channels 5 and 6, IOP channels 9 and 10), moved whenever either side has something to give and the other room to take. Of the IOP's devices, the BIOS needs answers from the CD/DVD controller (status, the MechaCon's version and clock: no disc yet) and from SIO2 (controllers and memory cards: none yet); the others keep what is written.

The CD/DVD controller's EEPROM (NVM) is emulated as a fresh one would be, as PCSX2 creates it: the region parameters of the BIOS's region, a dummy iLink ID, and the default system configuration (English, except in Japan and China); S commands answer as many bytes as the BIOS expects, from PCSX2's command table. The SPU2 makes no sound yet, but its status follows its DMA transfers, which take time (the sound libraries wait for a transfer to be under way, then finished).

With these, a retail BIOS boots its two CPUs, resets the EE twice (for EELOAD, then OSDSYS), loads OSDSYS from the IOP, reboots the IOP with the browser's modules, uploads its sounds, sets up the display and runs its drawing loop: VU0 macro instructions, and DMA to the GIF and VIF1, none of which is emulated yet. That is where step 3 ends and step 2 (the GS, the GIF and VIF paths, VU0 and VU1) begins.

Hardware facts (S command result sizes, the EEPROM layout and defaults, the SPU2 status bits) come from PCSX2's source; no code is taken from it (GPL).

## D25. The PS2's graphics: in software first

The Graphics Synthesizer is emulated in software, in Rust, as the reference for anything faster: its 4 MiB of local memory holds every pixel format in the GS's own layout (pages, blocks and columns per format), because games upload in one format and read in another, render to textures and reuse frame buffers as palettes. The rasterizer samples pixels at their top-left corner with a top-left fill rule, and runs the whole pixel pipeline per fragment: the texture function (with palettes and the four wrap modes; nearest sampling for now), fog, the alpha, depth and destination alpha tests, blending, and the write masks. The display circuits read the frame buffer out as RGBA.

Its inputs are emulated in order, without a schedule: DMA transfers to the GIF and the VIFs complete when started, VIF codes run as they arrive, and microprograms run to their end when started (MSCAL, VCALLMS, CMSAR1), so XGKICK reaches the GIF in the order the program meant. The vector units execute each instruction pair with both halves reading the registers as they were (the upper result winning on conflicts), Q arriving after DIV's latency, and the PS2's float rules; the other pipeline delays (flags especially) are not modelled yet.

With these, a retail BIOS shows its intro (the Sony Computer Entertainment swirl, then the PlayStation 2 logo) and, with a fresh EEPROM, its first-boot language screen, which waits for a controller. A GPU renderer (WebGPU, with the software one as its reference) and the speed of the whole (the EE at about 50 MHz of its 295 while the GS draws) are next, with controllers.

## D26. The PS2 in the web app: a module of its own

The PS2 emulator is a WebAssembly module of its own (`crates/web-ps2`), next to the PlayStation's, so that PlayStation games do not download it; the worker imports it only when a PS2 session starts. Its interface follows the PlayStation's where they overlap (frames, controllers, rumble), so the worker drives both the same way, and the features it does not have yet (discs, memory cards, save states, play together) are simply not offered. Until discs are read, a PS2 session is a console booted to its browser, started from the BIOS page.

Controllers are the PlayStation's DualShock (`texel-ps1`), which the PS2 accepts, behind SIO2: the IOP's driver starts a transfer before its DMA brings the bytes to send, so a transfer runs once they have all arrived (or when its results are read), and raises the SIO2 interrupt then.

## D27. PS2 speed: where the time goes

Profiled natively while the browser runs its intro and menus, the software GS takes about two thirds of the time: the browser shades about 2.3 million pixels per frame (full-screen passes with textured sprites, mostly), at about 17 ns each, bound by the GS memory's accesses rather than by computation. The EE interpreter takes most of the rest.

What was done: triangles and sprites step their attributes per pixel instead of interpolating each, the frame buffer is read only when blending, a mask or the destination alpha test needs it, the timers, interrupts and SIF are updated every 128 EE instructions instead of 32, and the EE's idle loop (NOPs and a branch back to them) is detected and skipped: while the EE spins there, time passes without instructions running. Together: from about 50 to 82 million EE cycles per second natively, and from 7 to 10.5 frames per second in WebAssembly.

What full speed needs: the GS on the GPU (its local memory in a GPU buffer, in its own layout, drawn by compute shaders), which the software GS remains the reference for; then the EE's code compiled to WebAssembly at run time.

## D28. The GS on the GPU: compute shaders over the GS's own memory

The GPU GS (`crates/ps2-gpu`, wgpu) keeps the GS's 4 MiB in a storage buffer, in the GS's own layout, and draws with compute shaders rather than the graphics pipeline: games read their frame buffers back as textures and palettes in other formats, and write one format over another, which a GPU's own texture formats cannot express, while compute shaders address the memory as the GS does (each format's layout as bit operations). The software GS stays the reference: it records what it is asked to draw (primitives with their registers, uploads, copies, palette loads), and the GPU replays the record, or both run and are compared.

Primitives are set up on the CPU (edges, attribute planes, page ranges) and drawn in batches: one dispatch over a batch's area, a thread per pixel running the batch's primitives in order, so a pixel's blending and depth test see the primitives before it. Threads run in no order between pixels, so a batch ends before a primitive that reads (as a texture) memory the batch writes, writes memory the batch reads, or writes the same memory through another layout. Palette loads go to a ring of palette slots, so a batch's primitives keep the palette they were drawn with. The same wgpu code runs natively (Vulkan, Metal, DirectX 12) and in browsers (WebGPU), within WebGPU's default limits.

Measured on two machines while a BIOS boots (12 s, from its intro to its menu), the GPU takes the GS's time away almost entirely: on an Apple M1 Pro (Asahi Linux's Vulkan driver), from 82 to about 300 million EE cycles per second (the EE runs at 295: faster than the real console, on average); on an AMD Ryzen 9 5950X with a Radeon RX 6900 XT (Mesa's RADV), from 66 to about 260. Profiled on the latter, the GPU driver takes 0.1% of the time and the EE interpreter nearly all of the rest: compiling the EE's code is the next speed-up, and the slower machine's single-thread speed is what separates the two.

Both drivers draw the same memory. The comparison with the software GS differs in two known ways: attributes are interpolated in 32-bit floats on the GPU and stepped in 64-bit ones in software, so depth (32 bits) and colours land one apart now and then (about 5% of the memory, mostly the depth buffer, during the BIOS intro's 3D); interpolating in fixed point in both, as the GS itself does, would make them agree exactly. And lines whose pixels share a column (a step shorter than a pixel along the major axis) are drawn once on the GPU, twice in software. Line pixels themselves are computed exactly, in integers, in both.

A shader compiler (Asahi's Honeykrisp) miscompiled a memory read with a load in each case of a `switch`: the reads are written with a single load after it.

## D29. The GPU GS in the browser: WebGPU on the worker's canvas, software otherwise

In the web app, the PS2 module draws with the GPU GS when the browser has WebGPU: the worker gives it the canvas (an OffscreenCanvas), wgpu makes a WebGPU surface of it, and each frame goes from the GS memory to the canvas without coming back to the CPU (the display circuits' compute shader, then a render pass scaling the picture to the canvas, nearest or bilinear as the player's setting says). The software GS then only records. A canvas has one kind of context for good, so the worker asks for a WebGPU adapter first, and gives the canvas to WebGPU only when there is one; otherwise, or if setting up fails before taking the canvas, the console draws in software on a 2D context, as before.

Measured in Chromium (headless), booting a BIOS: on an AMD Radeon RX 6900 XT, about 23 frames per second through the intro and 50 to 63 in the first menus, against 8 to 10 in software; even on a software Vulkan device, about 20 and 40. The EE's interpreter, in WebAssembly, is now what limits it.

Chrome's WGSL compiler reserves words wgpu's accepts (`smooth`): shaders are checked in a browser too, not only natively.

## D30. The EE's code compiled to WebAssembly, block by block, exactly as interpreted

In browsers, the EE's code is compiled to WebAssembly as it runs (`crates/ps2/src/ee/jit`). A block starts where the EE is (not in a delay slot) and runs to a jump and its delay slot, up to 64 instructions in its 4 KiB page; conditional branches leave it when taken and it goes on when not (a superblock). The integer instructions, the branches, and loads and stores to RAM are compiled (addresses translated by reading the TLB's page table directly); everything else, and every unusual case (a TLB fault, a table to rebuild, memory other than RAM, writes to compiled code), calls the interpreter for that one instruction, which stops the block if it took an exception or changed where the EE goes. A block is compiled the second time it runs, into a module of its own, which the browser compiles and instantiates with the emulator's own memory and function table; its function goes into that table, and the EE calls it from there, through a direct-mapped cache of the blocks run lately (valid while the address mapping has not changed). Writes to RAM lines (64 bytes) holding compiled code drop their blocks.

The interpreter stays the reference, exactly: blocks count their instructions as the interpreter does (one cycle each, brought up to date before any instruction they leave to it, so COP0's Count reads the same), and a block only starts when its first segment fits in what is left of the slice, each later segment checking it too, so slices end on the same instruction. Booting a BIOS compiled and interpreted gives the same registers, memory and GS memory every second (`frontend/scripts/check-ps2-compiler.mjs`), which is how the compiler is tested; natively, its modules are validated (`wasmparser`), as nothing runs them there.

Compiled blocks reach the EE and the bus by address, and Rust calls them by function-table index: that takes unsafe code. The workspace denies unsafe code (it forbade it until then): a module that needs it allows it, says why, and keeps it to the least, with a `SAFETY` comment on each block. The compiler's lives in one module of the PS2's WebAssembly bindings (`crates/web-ps2/src/jit.rs`, two unsafe blocks); `texel-ps2` has none.

Profiling then showed time spent idling. The EE's idle loop was skipped only when found at the start of a slice: it is now skipped wherever the EE enters it (the rest of the slice passes). The IOP spent nine instructions in ten in its kernel's idle thread (a jump to itself): after one instruction per slice (taking any interrupt raised), the rest of its slice passes when it is there. With both, natively, a BIOS boots at about 380 million EE cycles per second with the GPU GS (from 300); in WebAssembly, without graphics, from 24 to about 58 frames per second compiled (52 interpreted). In Chromium, with the GS on the GPU, the BIOS's menus run at full speed and its intro at 25 to 30 frames per second.

## D31. PS2 discs: the drive as documented, and a fast boot

The CD/DVD drive reads discs as ps2tek documents it: N commands (seek, read in CD blocks of 2048, 2328 or 2340 bytes, or DVD blocks of 2064 bytes with their header) take the time a drive takes, the blocks go to IOP DMA channel 3 as they are read, and the CDVD interrupt comes when the command completes; the drive and sticky status, the disc type (a PS2 DVD for an image of 2048-byte sectors, a PS2 CD otherwise: Redump keeps PS2 CDs as raw BIN/CUE) and the error register are what the drivers poll. The EE reads the drive's registers too (EELOAD checks the disc type), so they are on its bus as well. Discs are read through `texel-disc`, natively from files and, in the browser, through the worker's range requests (`texel-web-disc`, shared with the PlayStation's module).

Seeks take half the times ps2tek gives (about 15 ms for a short one, 50 for a long one; spinning up still takes a third of a second). Those figures are an emulator's estimates; with them, Jak and Daxter's sound driver (OVERLORD) loses a race against the EE: its loader thread sends its main thread a message from its own stack, and if the EE's first request arrives before the main thread polls for it (every 0.1 ms), the loader overwrites the message while handling the request, and the IOP crashes. Halved, the race goes the console's way, and further changes nothing.

Games boot directly (a fast boot): the BIOS starts as always, its kernel starts EELOAD, and EELOAD, which would start the browser (`rom0:OSDSYS`), starts the disc's executable instead (from SYSTEM.CNF). Its target is a string in its own memory, followed by the test mode's (`rom0:TESTMODE`), which a fast boot never uses: while the EE runs EELOAD, the target is replaced by the disc's, every time EELOAD is loaded again (when the IOP restarts), as long as the room is there (32 bytes; otherwise the browser starts). Booting through the browser instead would need the drive's MagicGate checks (the PS2 logo is decrypted with keys the drive derives from the disc), which are not emulated.

The IOP's modules print a lot (what they load, what fails), to nowhere on retail consoles. Every module calls stdio's `printf` through an import stub, which loadcore links to `printf` itself and which keeps its function number: `printf` is found by scanning IOP memory for stdio's linked import tables, and its calls are formatted from the IOP's registers and stack (`iop_printf`, a diagnostic the boot example turns on).

## D32. PS2 memory cards, and the transfers they need

Memory cards answer on SIO2's ports 2 and 3 as ps2tek's memory card page describes their commands; where each reply byte goes is what ps2sdk's open-source MCMAN and SECRMAN check (the acknowledgement 2Bh before the terminator at the end of short replies; data, their XOR and the terminator after the acknowledgement and terminator of reads; the new terminator after setting it). A card is 16384 pages of 512 bytes and 16 of ECC, kept as the IOP writes them, erased by blocks of 16 pages (to FFh); a new card is unformatted. MagicGate, the authentication SECRMAN runs between the card and the drive's MechaCon, is not computed: the card answers its vectors with zeros (and their XOR), and the MechaCon's commands 80h to 8Fh answer success, which is all SECRMAN checks of them.

Two SIO2 details matter for cards, whose drivers send several commands per transfer: by DMA, each command's bytes start a block of channel 11 (the rest of the block is padding), and each reply goes at the start of its own block of channel 12; and channel 12 waits for its transfer, which the drivers start after it.

Jak and Daxter also showed scratchpad DMA modes that were missing: interleave (after every TQWC quadwords, memory skips SQWC, from D_SQWC) and source chain with TTE to the scratchpad (each tag goes there before its data). Without them, the game's data in the scratchpad was wrong, and the EE soon read past its end. With them, the game draws its own screens and reaches its first 3D scene, where it stops for now.

## D33. PS2 sound: the SPU2's voices are the PlayStation's

The SPU2 is emulated with the PlayStation's voice: its ADPCM decoding, ADSR envelopes and volume sweeps are shared with `texel-ps1` (made public there, its own state unchanged so its save states still load). Around them, the SPU2's own: two cores of 24 voices, 2 MiB of sound memory addressed in halfwords, 48 kHz output; each core mixing its voices, its sound data input (fed by auto-DMA: streamed PCM, in blocks of 256 left then 256 right samples) and its external input (core 0's output, for core 1), as MMIX and the VMIX masks say, at their volumes (master, input, external). Transfers: the data port, manual DMA both ways (channels 4 and 7, taking time as before), auto-DMA (complete when the core has played all but a block). Interrupts on the IRQA address, for voices and transfers, through IRQINFO and the IOP's interrupt 9. The register layout follows ps2sdk's libsd headers and PCSX2's register names.

Reverb is emulated too, as the PlayStation's (the same algorithm, its registers and work area per core, at 24 kHz), fed by the voices and inputs the VMIXE masks and MMIX send to effects. The browser plays the PS2 at 48 kHz (the PlayStation at 44.1).

Sound also unblocked Jak and Daxter, which waited for its sound driver: it now runs its opening flight through the jungle.

## D34. PS2 save states: the machine serialised, the GS memory beside it

A PS2 state is the PlayStation's design (postcard, behind a tag and a format version, checked against the BIOS), over every part of the machine: both CPUs, their memories, the VUs and VIFs, the GIF and GS, the SPU2, the drive, the SIO2, timers, DMA and interrupts. Left out, as for the PlayStation: the BIOS (checked by hash), the disc and the memory cards (kept where they were; the cards are saved apart, by the server); and what is rebuilt (compiled code, dropped on loading; the TLB's lookup table) or only for diagnostics.

The GS memory (4 MiB) and the CLUT are stored beside the rest rather than in it: when the GPU draws, they are on the GPU, not in the software GS, so the state is taken in two steps, the machine at once and the GPU's memory read back (asynchronously in browsers, from a copy made at the same moment), and put back on the GPU on loading. A state is about 39 MB, 11 MB once the browser has compressed it, which MariaDB's default packet size (16 MiB) could soon refuse: the database is run with 64 MiB.

Checked with Jak and Daxter: a state saved at 20 seconds and run for 5 is identical, byte for byte, to the state of a console run for 25.

## D35. Jak and Daxter's drawing errors: VU1's TOP wraps at ten bits

Jak and Daxter drew huge triangles, stretched towards the top left of the screen. Diagnostics in the boot example (`DRAWS`: the GS commands of a frame, by draw context; VU1's packets by program, with `PROG` tracing a program's run and its microcode then, and `FINDXY` the GIF path a vertex came through) showed where: some VU1 packets held stale memory after their first vertices. The program that built them reads TOP (XTOP) to know which of its double buffers it works in, and compares it with zero; with BASE and OFFSET at 0x200 each, TOPS was 0x400 here, past the end of VU1's 1024 quadwords. Memory accesses wrapped, but the comparison did not, and the program set up the wrong buffer. TOPS is a ten-bit register: it now wraps, as do UNPACK addresses relative to it. The VUs' PC wraps at the end of micro memory too (Jak branches backwards across address 0 into code at the top), so that links saved by BAL and JALR are what the hardware saves.

With this, the logo, the title sequence and the jungle draw; some large triangles remain, sent by the EE through VIF1's DIRECT (path 2), which the VU1 fix does not reach. Drawing correctly costs: the jungle keeps VU1 busy at about its hardware limit (some 150 million instructions per second), several times what the VU interpreter does, which makes VU1's speed the next limit (compiling microprograms, as the EE's code is).

## D36. Input volumes are plain signed values

Tekken 3's music played only some of the time: its XA streams were read and decoded, then mixed at the CD input volume (1F801DB0h), which the SPU doubled as if it were a 15-bit fixed volume. Games setting 3FFFh were heard; Tekken 3 sets 7FFEh, which doubled wrapped to -4/32768, silence. The CD input volume is a signed 16-bit value, used as is; so are the SPU2's EVOL, AVOL and BVOL, which had the same mistake. Only the voices' and the main volumes, in their fixed mode, are 15-bit values to double.

## D37. PlayStation speed: a leaner rasteriser, and scaled drawing on the GPU

Profiled, the PlayStation spends little on its CPU and much on drawing at higher internal resolutions: every primitive is drawn twice, at native resolution into the real VRAM (games read it back, and textures come from it), then scaled. At 4×, Crash Bandicoot ran at 63 frames per second natively and 46 in WebAssembly: below the 50 a PAL game needs.

The software rasteriser now draws the same pixels with less work: each triangle row's span comes from its edge functions (the pixels where they are non-negative, solved exactly), rather than from testing its bounding box; what a primitive's pixels need (texture window, page, CLUT, blending) is worked out once per primitive; loops are specialised for textured and shaded primitives; rectangles step their texture coordinates instead of dividing; the displayed picture is converted through a table, a row's contiguous runs at a time. The CPU no longer copies its 32 registers after every instruction to model the load delay: the load landing is applied after the instruction, unless the instruction wrote the register. Frames and sound are identical, bit for bit, on three games at 1× and 4× (3000 frames each); at 4×, natively, from 63 to 117 frames per second (Crash Bandicoot), 98 to 160 (Tekken 3), 105 to 181 (Crash Team Racing); in WebAssembly, from 46 to 99. SIMD instructions in WebAssembly gained nothing: the compiler does not vectorise the rasteriser.

Where the browser has WebGPU, scaled drawing now happens on the GPU (`crates/ps1-gpu`), as the PS2's GS does. The software GPU still draws native resolution, exactly; it records, instead of drawing scaled, what changes the scaled VRAM: primitives set up as it would draw them (edge functions, attribute planes, spans), fills, copies and transfers (with the mask decisions taken on the native VRAM), and the native VRAM textures are read from, when it was drawn since last sent. Compute kernels replay them with the same integer arithmetic (the attributes' 64-bit sums emulated with 32-bit words), so that the GPU draws what the software would: the compare example checks it, and three games matched the software at 2×, 3× and 4× on every compared frame. Triangles and rectangles are batched (a thread per pixel, the batch's primitives in order); lines, whose scaled blocks overlap, and overlapping copies run in one thread, in order. At 4×, natively, Crash Bandicoot runs at 240 frames per second this way.

Compiling the CPU's code to WebAssembly, as the EE's, was tried (`crates/ps1/src/jit`, with the EE's encoder now shared from there): blocks that count cycles as the interpreter does, instruction cache included, and stop where it would look outside the CPU. It gains nothing as the machine is built: the peripherals catch up every 64 cycles, which bounds blocks to about five instructions, and entering a block costs what compiling saves (Crash Bandicoot: 279 frames per second compiled, 281 interpreted). It would take peripherals that say when they next need attention (an event schedule), so that the CPU runs long stretches; until then it is not turned on (nothing calls `setCompiler` for the PlayStation), and it still differs from the interpreter somewhere. (Both done: D63.)

## D38. PlayStation enhancements: precise geometry, perspective, widescreen

The PlayStation rounds every projected vertex to a whole pixel and draws textures without perspective: polygons wobble as they move, seams open, textures bend on large polygons. Rendering better than the console, while emulating it as it is, takes knowing where vertices really were: the GTE now keeps its projections' exact positions and depths (as RTPS and RTPT compute them, before rounding and saturation; only when nothing saturated or overflowed) in a table on the side, keyed by the screen position they were rounded to (the word a game hands the GPU, which it copies from the GTE through memory), valid for two frames (games draw a frame during the next). When the GPU records a triangle (with the GPU drawing the scaled picture), each vertex takes its exact position when the table has it, else its rounded one: neighbours sharing a vertex agree on it either way, which a triangle all exact or all rounded did not (cracks). Such triangles are drawn with float edge functions (with the same top-left rule: on whole positions they cover the same pixels), colours interpolated linearly, and textures in perspective when every vertex has a depth. The native VRAM, what the console computes and what games read back, does not change: the table is not in save states, and netplay is unaffected. In Crash Bandicoot, 96% of triangles are drawn this way.

Widescreen is the usual one: the GTE squeezes projected X by 3/4 around the screen's centre, and the picture is shown 16:9. It changes what the console computes (3D only: 2D is stretched, and games cull what they think is off-screen, so things may appear late at the sides), so it is off in netplay. Both are player toggles (precise on by default, with WebGPU; widescreen off). (Precise: opt-in, and drawn in software too since D66.)

Frame rates above the game's own take changes to each game: NTSC games run at 60 Hz, but most 3D games draw a new picture every other frame (Crash Bandicoot, NTSC: 30 pictures a second, measured), with their logic tied to it; there is no general switch for that.

## D39. The GPU draws while the CPU runs

D5 made the CPU wait for every bit of drawing: GP0 writes and GPU DMA added the drawing's time to the CPU's. On the hardware the GPU draws in parallel: its command lists go by DMA as the GPU asks for them, the CPU running in between, and games draw one frame while computing the next. Serialised, games heavy on both sides ran at half or a third of their frame rate: in their fights, Tekken 2 (US) drew 30 pictures a second, Tekken 3 (US) and Tobal No. 1 20, where they draw 60.

Drawing time now runs alongside: the GPU counts it down as the console runs, and says it is not ready for commands until it is done (GPUSTAT bit 26); a command list's DMA transfer ends, with its interrupt, when its drawing does (what games wait on), the CPU running meanwhile; a GP0 write waits for the drawing under way, roughly the command FIFO; other transfers to the GPU (VRAM uploads) wait for the drawing, as before. The native VRAM is still drawn at once. Drawing under way is not in save states: a transfer waiting for it ends when a state is restored. Tekken 2, Tekken 3 and Tobal No. 1 now draw 60 pictures a second in their fights (Tekken 3 PAL 50), Castlevania: Symphony of the Night and the Street Fighter Alphas still do; Gran Turismo (races at 25 page flips a second, menus at 50), Rayman and Spyro run as before.

The headless example now also counts changed pictures (per 50 frames), which interlaced games, drawing into one buffer, need: they do not flip pages.

## D40. Without WebGPU: scaled drawing on another core, and a resolution that gives way

Drawing on a real PlayStation's pace (D39) made software drawing at higher resolutions the limit: every primitive is drawn at native resolution (exact, what games read back) and again scaled, on the emulator's one core. Tekken 3 drew its fights at about 69 frames per second at 2× in WebAssembly, against the 60 needed, and fell below in heavier scenes; without WebGPU (Chromium on an Apple M1 under Linux), its music stuttered after fights.

The scaled picture is now drawn in another worker, on another core, as the GPU does it: the emulation worker records its drawing (the recording made for the GPU, D37) and sends it, encoded, to a drawing worker, where `gpu_record::Replay` draws it with the same rasteriser and paints the canvas. Recordings are never dropped (they change what is drawn next), only pictures: what was recorded while the drawing worker was busy goes with the next round. The replay matches the software's own scaled drawing on every compared frame (Tekken 3, Tobal No. 1, Crash Bandicoot, Castlevania: Symphony of the Night; 1×, 2× and 3×; the compare example's SOFT=1). It is used for the PlayStation without WebGPU, where there are at least three cores; Rust's WebAssembly threads, which would split drawing further, need a nightly toolchain.

And when emulation, or the drawing worker, falls behind the console's pace for two seconds, the resolution drops one step (the status says so); it rises back, up to the one chosen, after ten seconds with clear room for it (a guess: drawing grows with its pixels). In Chromium without WebGPU on the development machine, Tekken 3 then fights at 60 frames per second, at 2× when 3× is asked.

## D41. The SPU writes its capture buffers

Crash Team Racing stopped on its "Sony Computer Entertainment Europe Presents" screen. Its music fades out on an SPU interrupt: the game sets the SPU's interrupt address to 0x200, inside the buffer where the SPU writes the CD audio it plays, and waits for the fade to finish. The SPU did not write those buffers, so the interrupt never came.

The SPU now writes its four capture buffers in its RAM as it plays: the CD audio's left and right samples at 0x000 and 0x400, and voices 1 and 3 at 0x800 and 0xC00. That is 512 samples each, wrapping. Each write is checked against the interrupt address, and SPUSTAT bit 11 says which half is being written. The position is not in save states: a loaded state starts it again at the first sample, as a reset would. Crash Team Racing now plays its introduction. Eleven other games' pictures, flips and sound are unchanged over 2,400 frames: Tekken 3, Crash Bandicoot (PAL and US) and eight others.

## D42. A GPU command list's transfer ends with its last command in the FIFO

D39 ended a command list's DMA transfer when its drawing did. On the hardware it ends once its last words are in the GPU's FIFO, the GPU having drawn what came before, while the last commands still draw. libgpu tells the two apart: it sends a request at once when the transfer is over (then waits for the GPU to be ready), and queues it while the transfer is busy. A request with no parameters to copy is queued as a pointer to its caller's own packet, often on the stack. Crash Team Racing clears VRAM with a one-command list, and the next request, queued, then went from a stack overwritten since: garbage commands, among them a VRAM upload of size 0 (all of VRAM) that swallowed the game's next 262,144 words, its textures and commands. Its copyright screen and introduction were garbled.

The transfer now ends when the drawing left is no more than its last non-empty node's. That node is the last command for a one-command list, and usually the small first entry (OT[0]) for an ordering table. And once a list is sent, its channel's address holds the end marker (0xFFFFFF), as on the hardware: started again without a new address, the channel sends nothing. Crash Team Racing's introduction is now drawn right. Over 2,400 frames, the other test games' page flips stay as they were, Tekken 3's included (PAL and US). One US game flips a little more often: 50 rather than 47 per 50 frames.

## D43. Starting a console without a disc, with a game's memory cards

The BIOS page started a PS2 without a disc (to its browser), but not a PlayStation. Started so, the PlayStation runs its menu: its memory card manager and its CD player. Its retail BIOSes now have the same button; the PSP's and OpenBIOS have no menu of their own and do not.

Memory cards stay per game (D9: by serial, shared by a game's discs). A console started without a disc would have had blank cards, its manager showing nothing and keeping nothing. The console page now picks whose cards go in the slots: blank ones, not kept (the default), or a game's, written back to that game as it would be by the game itself. Changing them restarts the console. The games that have saved cards come first in the list, from a new endpoint, `GET /api/memcards` (their first disc, for a game on several). Shared, console-wide cards would have matched the hardware better, but would have mixed every game's saves on two 15-block cards, and changed how saves are kept: the per-game model stays, and the BIOS's manager works on one game's cards at a time. The PS2's console page has the same picker.

## D44. Accounts: OpenID Connect, invitations, and saves per user

D10 left authentication to an ingress. With friends who have no account at the sign-in provider, and saves that should be each player's own, the server now knows its users.

- **Who.** Users sign in with OpenID Connect, or, invited, with an e-mail address and a password. Administrators are OpenID Connect users the configuration names (groups or users); everyone else, invited users included, is a guest. Guests play, keep saves, open and join rooms; administrators also invite, manage users and rescan the library. Only signed-in users see the library; the web app itself (static files) is served to anyone, and shows the sign-in page.
- **OpenID Connect.** The server is the client (backend for frontend): authorization code with PKCE (S256), `state` and `nonce`. The sign-in under way is stored in the database, bound to the browser by a short-lived cookie (login CSRF); the callback uses it once. The ID token is checked with `ring` (the TLS provider already) against the provider's keys (JWKS, refreshed hourly and on an unknown key id): asymmetric algorithms only, issuer, audience and authorized party, expiry, issue time, nonce. Userinfo completes the claims (groups often come only there). The role is recomputed at each sign-in.
- **Pictures.** An OpenID Connect user's `picture` claim is fetched at sign-in, when its URL changed, and kept in the database; the page shows it from Texel's origin (`/api/users/{id}/avatar?v=<hash>`, kept by browsers until it changes), as its Content Security Policy allows no other, and the provider is not asked on every view. Users may be able to set that URL at the provider: the fetch takes https only (redirects too, three at most), 5 seconds and 2 MiB at most, and only a PNG, JPEG, WebP or GIF image (by its signature, so never SVG) is kept, served with its type, `nosniff` and a sandboxing policy of its own. Images are not decoded and re-encoded, sparing an image library; a failure never blocks a sign-in. Without a picture, an avatar shows the initials on a colour of the user's own.
- **Invitations.** An administrator creates a token (20 characters of an unambiguous alphabet, about 99 bits, in groups of five) and hands it over; the registration page takes it, typed or from its link (`/register?token=`). Tokens are used once, expire, and only their SHA-256 is stored. A reset token (for a forgotten password) works the same way. No e-mail is sent. Without OpenID Connect there is no administrator: `--create-invite` prints an invitation.
- **Passwords.** Argon2id (its default parameters), a random salt each, as PHC strings, hashed on a blocking thread. A sign-in for an unknown address checks a dummy hash, taking as long. Ten failures for an address hold it back for a quarter of an hour. At least 10 characters.
- **Sessions.** A random token (32 bytes) in an `HttpOnly`, `SameSite=Lax` cookie, `Secure` with the `__Host-` prefix over https; its SHA-256 in the database, with the ID token (to sign out at the provider too). Lookups are cached a minute (discs are read by hundreds of requests). Changing a password ends the user's other sessions; a reset ends them all.
- **Cross-site requests.** Unsafe requests and WebSocket upgrades must come from Texel's pages: `Sec-Fetch-Site: same-origin`, or an `Origin` equal to the public URL (or the request's host). Clients that are not browsers send neither, and are let through: they hold no victim's cookie.
- **Netplay without an account.** Opening a room takes an account (its members see the host under their account's name); joining does not. Looking a room up sets a cookie with its code, which lets its holder read that room's disc and BIOS, and only while the room is open. Signed-in members join under their account's name.
- **Saves per user.** Memory cards, save states and the BIOS chosen per game belong to a user. The saves made before accounts belonged to nobody and were dropped; as nothing had been deployed, the migrations were then reset to a single initial one, and the import of older versions' files (saves and hashes kept outside the database) removed.
- **Managing saves.** The Memory cards page reads the cards on the server: the PlayStation's directory (titles in Shift-JIS, animated icons through their palettes), and the PS2's file system (FAT, directories; titles from `icon.sys`). Saves are deleted, copied or moved between games' cards; a destination without a card gets a formatted one (the PS2's laid out as the console formats cards, its pages with their ECC: MCMAN reads such a card's root directory). A move writes both cards in one transaction.

## D45. Save states keep the GPU's and SPU's timing

D39 (the GPU drawing while the CPU runs), D42 (the command list waiting for that drawing) and D41 (the SPU's capture position) each left their new state out of save states: a frame's drawing time at most, a capture position, seemed not worth a format change. But a restored machine then runs differently from the one saved, and netplay relies on the opposite: a member whose checksum differs gets the host's state, and must then run in step. With Tekken 3, members fell out of step again within a second of every state, received the host's state again and again (126 MB in under three minutes for one of them), lagged, and dropped out.

Format 4 keeps them, after the rest (`Timing`: the drawing under way, the command list's transfer waiting for it, the capture position); formats 2 and 3 still load, as before (the transfer ends at once). With the headless example's `CHECKSUM` and `STATE` (save then load at the same frame), a reload during Tekken 3's menus or fights now leaves every later checksum as in a run without it; before, they differed within 60 frames. The CPU's pending load is still left out: it is empty between instructions, where states are taken.

## D46. Rooms are sessions, beside the pages: the host's games are the room's

A room followed one game, opened from the player and closed when its host left. It now lasts the session, and is no longer part of the player: its bar sits under the header on every page, and follows its members as they browse.

- **Opening.** Play together, in the header, opens a room without a game. The game the host starts is the room's (opening a room while playing makes that game the room's, as it is): the others are taken to it (`#/room`) and get the host's state, as members joining did. When the host leaves the game (back to the library, say), it stops for everyone, and the room waits for the next: every frame needs the host's input, so the others could not play on. A member who steps out stops holding the game up (`idle`: nobody waits for their input, the host takes back their controller), and steps back in with the host's state. PlayStation games only: PS2 netplay is not done (no checksum, states too large to send).
- **The connection in the page.** It was in the emulator's worker, and went with the player. The page now holds the room (members, chat, game, pings), and relays the game's messages to the worker, which runs the lockstep as before; a worker that is still starting queues them. Each game is a player of its own, as outside rooms.
- **Epochs.** Each change of game or host starts an epoch, counted by the server. Inputs, checksums and states carry its low byte, and requests (`hello`, `resync`, `playing`, `idle`) the epoch: those of an earlier one are about another game, or another host's frames, and are dropped. A guest asks for the host's state again until it gets it (the host may still be starting the game); the host's state lists who plays, whose input to wait for.
- **Handing over.** When the host leaves, the server makes the first other member with an account the host (one without an account was let in by a code only), or closes the room when there is none. In a game, the new host goes on from its frame, keeping the controllers with whoever has them, and the others get its state; out of one, the game stops for everyone.
- **Memory cards.** Only the member whose cards they are saves them: the host who loaded them. A member who took over keeps the session's cards, which came from the previous host, without saving them over their own; the next game they start is played on theirs.

## D47. A GPU command list that loops ends where it loops

Tekken 3 sends, at the end of some fights, a command list (DMA channel 2, linked list) whose nodes loop back: from its 106th node, 64 nodes round and round. The transfer was sent whole, up to a bound of a million nodes: half a second of drawing for the GPU's timing (D39), which the game waited for, its picture held half drawn (the winner's animation missing) and its sound neglected, four times a match.

- A list now ends where it comes back to a node it sent, found with a second walker going at half speed (Floyd's cycle detection: no memory of the nodes, one more read every other node). The loop's nodes are sent two or three times rather than a million; the game draws its winner's animation, and nothing stalls.
- Sending the list at the GPU's pace instead (the CPU running meanwhile, as on the console), in case the game mended it before the transfer got there, was tried: the game does not, it waits for the GPU with its interrupts off, and the transfer never ended. The list must not loop on the console: something earlier differs (not found); other emulators bound or cut such lists too.
- Lists that do not loop are sent as before (D42's timing).

## D48. Memory cards are the user's own, chosen before playing

D9 kept two memory cards per game (by serial), D43 let a console without a disc borrow a game's. A card belonged to a game: a save could not follow its owner to another edition but by copying, and a console's own habit, one card for many games, was out of reach.

- **Cards.** A card is the user's: named, of one console, with its image (`cards`). The Memory cards page lists a console's cards (sub-tabs, as the Games and BIOS pages), creates them (formatted by the server, for both consoles: the PS2's as the console's browser would), renames and deletes them, and works on their saves as before (delete one, copy or move it to another card), all on the server: the PlayStation's directory and the PS2's file system are read and edited there, without starting a console.
- **Before playing.** A game's page asks for its two slots' cards: the game's last ones, else the card used last, else (no card yet) a new one named after the game, made when it starts; or a blank card, not kept. The choice goes in the player's address (`#/play/<game>/<BIOS>/<card 1>-<card 2>`), and is remembered per game (`game_settings`, with its BIOS). A console without a disc chooses the same way; the PS2's game launch too.
- **Migration.** Each game's cards became cards named after its key and slot ("SLES-01893 card 1"), and stay that game's last cards: nothing changes for a game already played. The old table is dropped.
- **Netplay.** Unchanged: the host's cards go with its state, guests save nothing (D46).

## D49. The VUs' microprograms compiled to WebAssembly

Jak and Daxter's jungle needs about 160 million VU1 instructions per second of console time; the interpreter ran 15 million a second in the browser (5 frames a second). Each microprogram is now compiled, as the EE's blocks are (D30): a WebAssembly module per program, in the emulator's function table.

- **A program at a time.** Compiled from its start address when it runs the second time: the blocks reachable from there (to a branch and its delay slot, or to an E bit and the instruction after), a loop dispatching between them on the PC. A jump to a PC no block starts at, and the rare cases (a branch in a delay slot, an E bit on a branch), stop the program for the interpreter, which goes on with the same run.
- **The interpreter's results, exactly.** Each pair does what the interpreter does, in its order: Q's latency, the upper instruction's result (four lanes at once, in WebAssembly's SIMD: operands and results made PS2 floats, the MAC flags from the lanes' bits), the lower instruction, the commit, the flags recorded for the flag instructions four later. The rare lower instructions (the EFU, XGKICK, the random numbers) call the interpreter's. MIN and MAX now give the second operand on ties (+0 and -0), in both. Checked on Jak's jungle: the state, with the VUs' registers and memory, the same every second as with the interpreter (frontend/scripts/check-ps2-vu.mjs).
- **Microcode uploaded again.** Games upload one renderer's microcode after another to the same addresses, every frame (Jak: more than a dozen versions). A start address keeps up to 64 compiled versions, each with the instructions it was compiled from, checked against micro memory only after it was written to.
- **Result.** VU1 runs about 13 times faster (about 190 million instructions a second compiled), VU0 too; the jungle went from 5.4 to 7.9 frames a second (Node, the GS not drawing). The EE is now the limit (its interpreted instructions, COP2 among them), then VIF's unpacking.


## D50. The PS2 runs in slices of 512 EE cycles

The PS2 ran in slices of 128 EE cycles: the EE ran 128 instructions (compiled or interpreted, D30), then the IOP its share, then the timers, DMA, the interrupt lines and the rest caught up. With the EE and VUs compiled (D49), the slices themselves cost about a tenth of the time in Jak and Daxter's jungle.

- **512.** In WebAssembly, the jungle runs at 11.5 frames a second with slices of 512 (10.9 with 256, 10.2 with 128). Interrupts are seen up to 512 EE cycles late (1.7 µs; a scanline is about 18,700), and the IOP runs 64 of its cycles at a time instead of 16.
- **Tested on the library.** Eighteen PS2 games booted for a minute of console time at 128, 256, 512 and 1024 (natively, start and cross pressed in turn, a frame a second compared): the same games get as far, with the same SIF traffic and primitives drawn within a fraction of a percent. Half of them do not get past a black screen in that minute, so for those only their boot is tested.
- **What it found first.** At 512, Jak 3 waited forever for the IOP: its DMA interrupt was raised only when a channel finished with the master enable on, not when the kernel turned the enable back on with a flag up, as DICR bit 31 rising does on the console. Fixed; two games that hung at boot at some slice lengths boot at all of them since. A game hanging with longer slices points to such a race in the emulation rather than to the slice: the console has none.
- **Not longer, for now.** 1024 behaved the same in that test but gains little more; slices that end early at the next event due (timers, VBlank, DMA) would allow longer ones where nothing is due.

## D51. Zipped disc images, read in place through a seek index

Disc images are often kept zipped. The server reads an image inside a zip without unpacking it, for both consoles, like CHD and PBP (a virtual file, decompressed on the fly for the ranges the browser asks for).

- **Stored entries** are read where they lie.
- **Deflated entries** are one stream, decompressed only from its start. It is decompressed once (checking its size and CRC), recording a resume point at the end of a deflate block every 4 MiB of output: where the compressed data is, to the bit, and the 32 KiB of output before it, which later blocks may refer back to (zlib's zran method). A read starts from the closest point before it: a fresh decompressor, primed with the bits left in that byte and given the 32 KiB as dictionary; one that already stands between that point and the read goes on instead, so sequential reads cost nothing more. The index is kept in the state directory (`cache/zip-index`), named after the zip (path, size, modification time) and the entry (index, name, CRC): a changed zip gets a new one.
- **Not at startup.** The scan only names the indexes: building them in it held the server's start (it opened its port after the first scan) for seconds per GB of new zips. They are built after it, one at a time, by a background task; an image played before its turn is indexed then, its first read waiting (before the lock the open images share, so other players' reads go on). The server also serves at once, the first scan in the background (`/readyz` answers 503 until it is done).
- **Measured** (on a desktop): Jak and Daxter (1.4 GB ISO, 938 MB zipped) indexes in 3 s, its index 9 MB; a 4.4 GB DVD (ZIP64) in 10 s, 31 MB. Random 64 KiB reads take about 4 to 5 ms, 10 at most; sequential ones well under a millisecond. The SHA-1 the server computes through the zip is the ISO's.
- **zlib's interface.** Priming and stopping at block boundaries are in zlib's C interface only: `libz-rs-sys`, the same Rust implementation as `flate2`'s (`zlib-rs`). Its calls are unsafe, so `zipimage` allows unsafe code (D30), with its reasons.
- **Not read:** Deflate64 (Windows' compression for very large files), and other methods; the scan says so and skips them. CHD stays the better format for discs: smaller, and random access by design.
- **BIOSes in zips**, for both consoles: a BIOS is small (512 KiB, 4 MiB), so the scan decompresses the zips' entries of a BIOS's size whole and identifies them by content, as files; the server decompresses one again when a player asks for it. A zip may hold any number of them (a whole BIOS directory zipped scans as it does unzipped). The `SOURCE.md` that describes an OpenBIOS or OpenPS2BIOS image applies to the file next to it, not to one in a zip.

## D52. Several library directories, merged

A library may be spread over several directories (another volume, a second collection). Each console's BIOS and game settings (`TEXEL_PS1_BIOS`, `TEXEL_PS1_GAMES`, `TEXEL_PS2_BIOS`, `TEXEL_PS2_GAMES`) take several directories, separated by `:` as in `PATH` (or the option repeated). They are the whole library's configuration: the single library root they used to default under (`TEXEL_LIBRARY`, with its fixed `ps1/bios`… layout) is gone; their defaults are those directories under `/library`, where the container and the Kubernetes manifest mount it.

- **Merged as one.** A game's path is relative to its directory (`games/…`, `ps2/games/…`), whichever directory it is in: its id, and so its saves, settings and verification hash, do not depend on where it lies. Games can move from one directory to another, and a directory can be added, without anything to migrate; with one directory, nothing changes.
- **Duplicates.** A game found at the same relative path in two directories is taken from the first listed, and the scan warns. A BIOS is identified by its content: found twice, it is listed once.

## D53. Redump's SBI files, by Redump name

Redump publishes the SBI files of every LibCrypt-protected disc (D19) as one set. A copy next to each protected image works, but the set covers every protected disc at once. It was first kept in a directory of the library (`TEXEL_PS1_SBI`); the server now downloads it with Redump's DATs (D54) and keeps it in memory (235 files, about 100 KiB). The files keep Redump's names (`Disney's Tarzan (Europe).sbi`), so a disc finds its file by its Redump name.

- **Not by serial.** A serial is shared by a disc's revisions and variants, and their SBI files may differ: Spyro - Year of the Dragon (Europe) Rev 0 and Rev 1 are both SCES-02835, with different files, so one of them would get the other's and stop at its protection check. Some protected discs have no serial in libretro's table (betas, a demo, some French, Spanish and Scandinavian releases), and others several, or odd ones (`SCES-02105/P`).
- **Lookup.** A disc's own file, next to its image, comes first (it may be the only copy, or one the set lacks). Otherwise, a disc whose hashes identify it gets the file of its Redump name, if any. A disc not identified yet (not hashed, or a dump Redump does not list) has only its serial: the file of that serial's discs is used only when they all have the same one (the EDC and non-EDC variants of CTR do), and none otherwise; once hashed, it gets its own.
- **Zipped discs.** A zipped disc may carry its own, next to its CUE sheet and BINs: the one named like its CUE sheet or image, or the zip's only one when it holds one disc (decompressed when asked for); a file next to the zip still comes first.
- **When.** The lookup is done when the game's page or the player asks, since a disc's identity changes as it gets hashed.

## D54. Redump's files from redump.info, downloaded when they change

The server keeps Redump's files for each console in its state directory (`cache/dats`): the game DAT, the BIOS DAT, the CUE sheets, and for the PS1 the SBI files (D53), from redump.info's downloads, with libretro's DAT for serial numbers. They were downloaded from redump.org when older than a week (`TEXEL_DAT_MAX_AGE_DAYS`), the BIOS DATs once, pinned by their SHA-256 as they had not changed since 2016; redump.info has new ones (2026), in XML.

- **When they change.** At each start (in the background) and with the periodic rescans, a HEAD request per file asks for its version: Redump serves each download under a name carrying its version (`Sony - PlayStation - Datfile (10986) (2026-11-24 13-19-14).zip`), libretro's files have an ETag. A file is downloaded only when it is missing or its version is not the one in `versions.json`, next to them; unreachable, the copy at hand is kept. `TEXEL_DAT_MAX_AGE_DAYS` is gone.
- **Formats.** The game DAT is unzipped (as before); the BIOS DAT is XML now, `machine` entries read as `game` ones (a cached clrmamepro one still reads until replaced); the CUE sheets and SBI files are kept as Redump zips them. The SBI files are read into memory with the DATs.
- **Artwork looked for again.** A game whose artwork was not found is not looked for again for a week (a `.missing` marker); new DATs end that early. They can rename a game, and free a name libretro-thumbnails still files its images under, which the lookup only tries when no other game has it: Gran Turismo (Europe), "(Europe, Australia)" since, found no box art under either name while redump.org's DAT still named another disc "Gran Turismo (Europe) (En,Fr,De,Es,It)", and kept its marker after redump.info's renamed that one "(EDC)". A marker older than the DATs' `versions.json` (written when one changes) no longer counts.
- **CUE sheets** go to BIN files found without theirs (in a directory, or a zip): a multi-track game's tracks were each taken for a disc of its own, its music lost. The scan matches them to a Redump game by their names, when they are Redump's (every track of a game there), else by their sizes, when they are every track of one game only (two tracks or more; equal sizes in the files' order), and uses that game's sheet with the files' own names; the background hashing then verifies the match as for any game. The game is keyed by its first track's path, as that file alone was before. The scan gets the DATs, and runs again when a refresh brings new ones.

## D55. The open-source BIOSes, downloaded by the server

OpenBIOS (PCSX-Redux's, MIT) lets PS1 games start without a BIOS dumped from a console, and OpenPS2BIOS (MIT, experimental) may do the same for the PS2. They were fetched by scripts kept with the library, which also wrote the `SOURCE.md` the scan reads for their versions. The server now fetches them itself, at start (in the background, after the first scan), into its state directory (`cache/openbios/ps1`, `ps2`), which the scan takes as BIOS directories besides the library's (a copy in the library is listed once: a BIOS is identified by its content).

- **Newest, once.** OpenBIOS has no release of its own: every PCSX-Redux build ships it, and builds are published on distrib.app (nightly). The server takes the newest Windows build (a plain zip, where the Linux one is an AppImage, its files in a squashfs), checks it against its manifest's SHA-1, and reads `openbios.bin` out of it (512 KiB, OpenBIOS's mark at 0x78). OpenPS2BIOS comes from its newest GitHub release, checked against GitHub's SHA-256 of the asset and the release's `.sha256` file, its size, and identified as a PS2 BIOS. A `VERSION` file keeps the build or release: one already there is not downloaded again (OpenBIOS itself changes far less often than the builds: build 938's is byte for byte build 585's).
- **Where it comes from.** Each gets a `SOURCE.md` as the scripts wrote it (build or release, date, commit, SHA-256), so the BIOS's page says so.
- **Optional.** `TEXEL_FETCH_OPEN_BIOS=false` turns it off; the scripts still work for a library kept by hand.

## D56. The scan reads BIOSes one at a time

A library holding Redump's PS2 BIOS set (hundreds of 4 MiB images, each in a zip of its own) brought the server past its 512 MiB in production, its container killed seconds after each start. The BIOS scan read every file and zip entry of a BIOS's size into memory before identifying any of them. It now reads them one at a time, as it identifies them: on a library with that set, the server's peak went from 817 MB to 94 MB (the DATs and the server alone take 90), and stays at about 130 MB with the verification and the zipped images' indexing running.

The seek index of a zipped image (D51) also kept every resume point's 32 KiB uncompressed until the end, then compressed them all: they are compressed as they are recorded, and written out piece by piece. Indexing a 4.4 GB disc takes 59 MB at most, about its index's size.

## D57. VU1's work queued until the EE side needs it

VU1 ran each program to its end when started, inside the EE's time: about a quarter of the time in Jak and Daxter's jungle, once compiled (D49). A VU1 running beside the EE, as on the console, needs its work to be separable from the EE's, and the emulation to stay the same from run to run (save states, netplay, the compiler's exactness checks).

- **Queued.** VIF1 no longer acts on VU1: its data writes (UNPACK, a masked one writing the lanes it sets, not read and rewritten), microcode (MPG), programs (MSCAL, MSCNT) and DIRECT data (path 2, to keep its order with VU1's XGKICKs) go to a queue, with the programs the EE starts (CMSAR1) and VU1 resets (FBRST). VIF0 acts on VU0 at once, as before. The VIF itself, its registers and interrupts, stay on the EE's side.
- **Run when needed.** The queue runs, in order, when something needs what VU1, the GIF and the GS own: the EE or a DMA touching VU1's memory, the GIF's path 3, the GS's registers, the vertical blank, a save state (`Ps2::settle`). Those points depend on the EE's side only: a run is the same each time. What VU1 sends the GS reaches it there, not when the program starts, at the latest at the next vertical blank, as a real VU1, which runs beside the EE, would send it later than an instant one; the frame's picture is the GS's at the vertical blank.
- **Measured.** In Jak's jungle the queue only runs at the vertical blanks: VU1's work waits about a frame (4.9 million EE cycles) on average, time it could run beside the EE. The compiled EE and VUs still give the interpreter's states (BIOS, Jak), and the eighteen games of the library pass progress as before (the same frames; primitives drawn within 0.1%). Queued, Jak ran about 5% slower than with an instant VU1 (12.4 frames per second against 13.1, in Node): the work was written to the queue and read back later, rather than straight into VU1's memory.
- **VU1 in a worker.** With a `Vu1Backend`, the queue encodes VIF1's words (as they reach VIF1, its data still packed) and the EE's starts and resets into a stream of bytes, sent in 64 KiB batches to a `Vu1Engine`: a VIF1, VU1 and a GIF that records, rather than sends to a GS, what XGKICK and DIRECT give it. The EE side's VIF1 keeps its registers, interrupts and counts only: its UNPACKs count vectors without reading their values, unless they change its registers (MODE 2, accumulating into the row). An XGKICK recorded reads the packets' tags only, for their length, and copies them whole. At a sync point the EE side waits for the batches sent, then gives the records to the real GIF and GS, in order. VU1's state comes back when the EE side reads VU1's memory or saves; its writes to that memory, and a state loaded, go to the engine. In browsers (`vu1-worker.ts`, where the page is cross-origin isolated and has four cores or more), the batches and records go through two pipes in SharedArrayBuffers, waited on with `Atomics.wait`; natively, a thread (the boot example's `VU1THREAD=1`). Without a backend VU1 acts at once, on the bus's VU1, and only its output waits: its GIF records it, replayed at the same points. The same states with VU1 anywhere (netplay between machines with and without the worker); sending VU1's output to the GS at once would not be (a FINISH or SIGNAL would interrupt the EE earlier).
- **Measured, the worker.** `check-ps2-vu1-worker.mjs` runs Jak's jungle for 20 s with VU1 inline and in a worker: the same state every second, 16.1 frames per second in the worker, 12.5 inline, 13.0 before the queue (18.1, 14.0 and 14.4 in the second half). Sending VIF1's words rather than the vectors they unpack took the queue from 6.8 to 3.8 GB, and the worker from 14.5 frames per second to 16.1. The worker is busy half the time; the EE side spends about 7% of it sending batches (2.4 s of 75), waiting at the vertical blanks (3.0 s) and replaying records (Jak sends 600,000 quadwords a frame through XGKICK). Seventeen games of the library reach the same state after 15 s with VU1 inline and in a thread. Natively, with VU1 interpreted, the thread takes Jak's 10 s from 75 s to 43 s.
- **Not done: WebAssembly threads.** One memory shared by both workers would copy nothing (about 5 to 8% of the time left), but needs the standard library rebuilt with atomics: a nightly toolchain, where the project builds on a stable one.

## D58. Artwork under the names libretro-thumbnails uses

Artwork comes from libretro-thumbnails, by Redump name, but the repository keeps many images under the names discs had when they were added, which Redump has changed since: a language tag added (`World Cup 98 (USA)`, now `… (En,Fr,De,Es,Nl,Sv,Da)`), a region list grown (`(USA)`, now `(USA, Canada)`), a capitalisation changed (`WipEout 3`, now `Wipeout 3`). A name that does not find an image is tried again in these forms, in order:

- **Older names**: without the language tag, with only the first region, both; only those no other game of Redump's DAT has, so that another release's box art is never taken.
- **Another case or punctuation** (`Mission Pack 1` for Redump's `Mission Pack #1`): GitHub serves the files case-sensitively, so the names are looked up in a list of the repository's file names (two requests to GitHub's API per kind of image: the top directory, then that one), cached a week in the state directory, compared by their letters and digits only; a name that matches several files takes the one differing only in case, or none.
- **The game's YAML file**: `thumbnails:` names the images outright, for renames these cannot guess; a game Texel cannot identify then gets its images too.

An image found under none of them is remembered as missing, and tried again after a week, when the DATs change, or when the lookup tries more names (the marker holds the version of the lookup that wrote it).

## D59. A vertical blank's interrupt waits for the next read of INTC_STAT

Some games wait for the vertical blank by polling INTC_STAT for VBON with interrupts enabled and VBON unmasked (Jak and Daxter: The Lost Frontier, Ico). The EE took the interrupt as soon as the bus raised VBON, between slices, and the kernel's handler cleared the bit before the loop could read it: the games waited forever. On the console, a load of INTC_STAT under way when the source rises returns it, and the interrupt is taken right after.

- **Held until read.** A vertical blank (VBON, VBOF) the bus raises waits (`Intc::fresh`, out of INT0) while the EE runs the next slice's first cycles, until the EE's next read of INTC_STAT: the EE stops right after it, as when it is found polling, and the interrupt is taken there. Without such a read, after 32 cycles.
- **Not longer.** Holding the interrupt for a whole slice, or 32 cycles regardless of reads, broke three games of the library (R-Type Final, DBZ Budokai, Spyro: A Hero's Tail): having seen VBON, they acknowledge it themselves, and their own vertical blank handler then never runs. The timers' interrupts and those of the GS and the VIFs are not held.
- **Measured.** Over the 18 games of the library, 60 s each: Ico (its 50/60 Hz choice, then its memory card prompt) and The Lost Frontier (its language menu) now start, where they showed nothing; 15 others give the same frames and primitives as before, DBZ Budokai 3% fewer primitives, the same menu.
- **Save states** keep their format: what is held never outlives a slice.

## D60. The IPU decodes MPEG as the console's does

Games play their movies on the IPU, the EE's MPEG-1/2 decoder: GTA San Andreas and the Tenkaichi games waited on it, as it was not emulated (its registers only kept what was written). `ipu.rs` emulates its commands, its FIFOs and DMA channels 3 (from it) and 4 (to it); the rest of a movie (headers, motion compensation, which picture when) is the games' code.

- **Commands.** BCLR, FDEC and VDEC read the bitstream (VDEC's tables: macroblock address increment, macroblock type by picture type, motion code, dual-prime vector; escape and stuffing returned alone, as the games' decoders expect); SETIQ, SETVQ, SETTH load tables and thresholds; BDEC decodes a macroblock to 16-bit samples (intra, or its coded block pattern first), IDEC an intra slice to RGB, macroblock after macroblock; CSC and PACK convert colours (RGB32 with alpha by the thresholds, RGB16 with or without dithering, 4-bit indices into the colour table). MPEG-1 and MPEG-2 inverse quantisation (MPEG-1's oddification, MPEG-2's mismatch control, the non-linear quantiser scale), zigzag or alternate scan, an inverse DCT in double precision. The code tables are the standard's, as bit strings; a test checks them prefix-free.
- **Input.** A command that needs more of the bitstream than there is waits, busy, and goes on when more comes, from the start of the macroblock it was decoding (the start of the command, for the others): nothing it did is kept before a macroblock is complete. It takes what it needs from channel 4 as it reads, as the console's decoder empties the FIFO; IPU_CTRL and IPU_BP count the FIFO from what it read, not from where it goes on, or a game feeding the FIFO itself would wait for room a macroblock longer than the FIFO never makes.
- **Measured.** Over the library's 18 games, 60 s each: GTA San Andreas plays its Rockstar logos and its intro (P and B pictures, its motion compensation on the EE), with the right colours; Grooverider gets past its movies to its title screen and menus, Sitting Ducks plays its intro and reaches its main menu (both from a few hundred primitives to millions); DBZ Budokai Tenkaichi shows pictures for 29 s rather than 21. The games that do not use the IPU run as before. Tenkaichi 2 and 3 use it once (a BCLR) and stop elsewhere. Save states hold the IPU (format 2: older states are refused).

## D61. A disc read ends once DMA has its data

The drive emulation read a command's sectors into its queue, ahead of DMA, and signalled the read's end (data ready, command complete) as soon as the last sector was queued. The IOP's CD driver reads some requests in chunks (the DBZ Budokai Tenkaichi games: 54 DVD sectors in DMA transfers of six), setting its DMA up again after each: it got the read's end while its data was still queued, failed the read, retried it once, and gave up; the game then polled the drive's error status forever.

- **After DMA.** A read now ends once DMA has taken every sector it read, as the console's drive, whose buffer cannot get ahead of DMA, does.
- **Measured.** Over the library's 18 games, 60 s each: DBZ Budokai Tenkaichi 3 reaches its title screen (from 2 primitives drawn to 25.8 million), Tenkaichi 2 and Tenkaichi get to their controller check ("no DUALSHOCK 2 connected": the controller, a PlayStation DualShock, is next), Tenkaichi shows pictures for 41 s rather than 29; DBZ Budokai 2 and 3 draw more in their first minute. The others run as before, within timing, but DBZ Budokai, which reaches its memory card prompt 8 s later (at 66 s rather than 58, the same sectors read). It streams in small reads meanwhile, none stuck (no block left waiting, the drive steadily about 260 sectors a second): its reads ended earlier than their data moved before, a little each, hundreds of times.

## D62. Other PS2 firmware, listed with the BIOSes

A library may hold PS2 firmware other than console BIOSes: Redump's BIOS set has the DVD player's, and dumps of arcade boards' BIOSes and of the MechaCon's firmware circulate with it. The scan only looked at 4 MiB files, and dropped the DVD players of that size as not BIOSes.

- **Recognised by content.** In the BIOS directories, files of 4 MiB, 2 MiB and 272 KiB (and zip entries of those sizes) that are not a console's BIOS are identified (`texel_ps2::bios::identify_firmware`): the DVD player by its ROM's file system holding `DVDVER` (the version from `DVDID`, whose `DVDVER` 3.04M's is a build tag; per region from 3.10), its date from `EXTINFO`; an arcade board's BIOS by a `ROMVER` of type Z (`0100TZ20000306` in every build: the build's date is `EXTINFO`'s); the MechaCon's, which has no file system, by its size and its name (`ps2-mechacon-504-20030408…`: 5.04, of 2003-04-08). A ROMVER of type Z is never a console's BIOS, whatever its size.
- **Listed, not booted.** They are a library list of their own (`/api/firmware`), never among the BIOSes a game or the console can start with: the BIOS page shows them under the PS2's BIOSes, verified against Redump's BIOS DAT, which lists all three kinds (the arcade BIOSes as the Namco System 246 and 256 boards' and their COH-H models).
- **Not emulated.** The DVD player would need DVD-Video discs, CSS and the later models' encrypted EROM; arcade games need their discs, their security dongles and a JVS I/O board; the MechaCon's commands are answered by the emulator itself (HLE), as every PS2 emulator does.
- **Measured.** Of a library's 59 such files, all are recognised (39 DVD players, 5 arcade BIOSes, 14 MechaCon firmwares) and verified against Redump but one, an 8 MiB dump of DVD player 3.02C (twice its size, the image of 3.02C being there too).

## D63. The PlayStation's CPU compiled, peripherals on events

The CPU compiler (D37) was parked: it gained nothing while the peripherals caught up every 64 cycles, and it parted from the interpreter. Both are fixed, and it is on in browsers.

- **No divergence.** A lockstep check (`check-ps1-lockstep.mjs`: a compiled and an interpreted console, compared where their cycle counts meet) found the CPUs equal; what differed was four fields only the instruction being executed uses (its address and word, whether it is in a delay slot, its extra cycles), which every step sets before reading and only an exception reads, but which save states held: a compiled block does not set them for each of its instructions. They are saved as zero (the format is the same: older states load). A state between instructions no longer depends on how the last one ran, and compiled and interpreted consoles reach the same state: netplay peers may differ.
- **Events, not slices.** The peripherals catch up when the next of them has something to do: the vertical blank, a command list's drawing ending, a timer reaching its target or overflowing (with its interrupt on), the SPU's next sample (its interrupt on), the drive's next response or sector, a controller transfer or its acknowledgement, at most every 32768 cycles; and, as before, on every I/O access, after which the deadline is worked out again (the access may have started something). Compiled blocks run to that deadline (read from the bus).
- **Cheaper blocks.** A block's code is compared with RAM only after a write to its pages (RAM counts writes per 256-byte page: the bus's stores, DMA and compiled stores), the block map hashes with a multiplication, and a block whose branch goes back to its start loops without returning. A loop that only reads memory and computes from what it read (a wait for a vertical blank's counter) does the same every round from its second, as long as memory does not change, which only the deadline can bring: its rounds up to the deadline run at once, exactly as the interpreter would.
- **Modules of 64 blocks.** Each block was a module of its own. Firefox's cost per module grows with how many there are (63 ms per thousand at first, 863 by the sixteenth thousand), and past about 16000 it runs out of memory: Spyro the Dragon reached that within seconds, and fell to a few frames per second. Hot blocks are now compiled at once but installed together, a module for up to 64 (`Jit::flush`: when the batch is full, and at the end of each frame), the function table grown once for them. In Firefox, Spyro the Dragon then runs at 258 frames per second compiled (206 interpreted), with 48000 blocks and no failure; in Node.js, Crash Bandicoot from 337 to 460.
- **Compiled in the background, a little at a time.** Each batch's module is compiled by the browser off the emulation's way (`WebAssembly.compile`), its blocks interpreted until it is ready (they run the same either way, so when they switch does not matter), and a frame compiles at most 256 blocks, the rest a few frames later. In Firefox on a laptop, Spyro the Dragon loading new code stalled for up to 176 ms (1826 blocks at once); in Chromium, its slowest frame went from 31 ms to 16.
- **SIMD.** WebAssembly builds use SIMD (`.cargo/config.toml`), which the compiler uses in the drawing's loops; flat triangles without semi-transparency or the mask check fill their rows at once (the same pixels: 150 screenshots compared at 1× and 3×). The GTE's commands did not show in profiles: not rewritten. At 3×, a third of the time goes to converting the displayed picture to RGBA for the canvas: it is bound by memory (2 MB read, 4 MB written a frame), vectorised (now, without a table) or not; showing the 15-bit picture as it is removes it (D64).
- **Measured** in Node.js on WebAssembly, 20 s of each game: Crash Bandicoot from 237 to 460 frames per second (compiled, in modules of 64 blocks; 272 interpreted), Tekken 3 from 265 to 530 (311 interpreted); drawing at 3× in software, Crash from 136 to 227. Compiled and interpreted consoles stay the same in Crash Bandicoot, Tekken 3 and CTR (`check-ps1-compiler.mjs`). Against the 64-cycle slices, games run the same scenes; intros and attract modes drift by a few frames after 20 to 50 s.

## D64. Pictures shown through WebGL, from VRAM as it is

Without WebGPU, every frame went from the PlayStation's VRAM (15-bit colours) to the canvas through RGBA: converted in the core (a third of the time at 3×, bound by memory, D63), copied into a JavaScript array, put into a staging 2D canvas, drawn scaled onto the visible one.

- **No conversion, no copy.** The core says where the displayed picture is in its memory (`Emulator.picture`, `Replayer.picture`: an address, VRAM's row length, the picture's place: numbers, no unsafe code); the worker views the module's memory there and uploads the rows to a 16-bit integer texture (WebGL's unpack row length and skips select the rectangle); a shader widens the colours as the core does (`(c << 3) | (c >> 2)`) into an RGBA texture the picture's size, which is drawn to the canvas, filtered when smooth (through mipmaps when shrunk). A picture wrapping around VRAM's edges is copied out first (rarely).
- **RGBA where it must be.** The PS2's pictures, the PlayStation's 24-bit ones (movies) and a display turned off still come as RGBA, now made only when asked for (`frame`), and are uploaded as they are. Netplay's hidden half is drawn on a small 2D canvas and shown as a texture; screenshots read the RGBA texture back. Without WebGL 2, the 2D canvas as before.
- **Checked** in Chromium (SwiftShader and an AMD GPU): what reaches the canvas is the RGBA conversion's picture, pixel for pixel, at 1× and 3× (the BIOS's logo); RGBA pictures too. At 3× shown at 1280×960, a frame takes 0.2 ms to show rather than 8.8.

## D65. Steadier frames: one per tick, the disc read ahead

With sound, the audio queue paces emulation (D3): the worker runs frames while the queue holds less than about 70 ms. A player could see small, regular hitches: in Spyro the Dragon, on a laptop, a frame shown late about ten times a second, and one stalled by 80 to 100 ms about every second.

- **A frame per tick.** The worker ran up to four frames in a tick when the queue was short, showing only the last: the others were never seen. It runs one, shown, and the next tick (4 ms later) another; several only when the queue is below half its target, to catch up.
- **The disc read ahead.** The core reads the disc in chunks of 112 sectors, synchronously, from the server, which may be unzipping the image: a chunk about every 0.75 s in Spyro, each stalling emulation 80 to 100 ms. After each chunk, the worker fetches the next in the background; the core finds it there when it asks (games read their discs mostly in order), else reads it as before. The data is the same: emulation does not change.
- **Measured** with a log of the frames shown late (more than 1.5 frames after the last), in Firefox on a laptop, Spyro the Dragon at 3×: from 1223 in 123 s (117 over 100 ms) to 648 in 93 s (3 over 100 ms), with the compiler's changes (D63); those left are frames whose emulation takes 15 to 25 ms there, near a PAL frame's 20.

## D66. Precise geometry in software too, and opt-in

Precise geometry (D38) was drawn by the GPU renderer only: without WebGPU, the drawing worker's software replay skipped the precise triangles, so the toggle was greyed out (Firefox, and Chrome where WebGPU is off).

- **In software.** The replay draws a precise triangle as the GPU renderer's shader does (`Raster::exact_triangle`): float edge functions at the pixels' corners with the console's top-left rule, colours interpolated linearly, texture coordinates in perspective when every vertex has a depth; then texels, dithering, semi-transparency and the mask as any pixel. It is available wherever the picture is drawn from a recording: on the GPU, or in the drawing worker (the worker says so when it starts); only drawing in the emulation worker itself (a machine without a core to spare) has none.
- **Opt-in.** It only changes the picture, but it is not the console's picture (some 2D-looking effects drawn with projected vertices may differ): off unless the player turns it on, as widescreen.

## D67. Cheats and patches, from DuckStation's database

Games draw only so far, and some only at 30 fps: each game's own code decides, and no emulator setting changes it. What does is a patch for that game: GameShark-style codes that rewrite its code or data as it runs. DuckStation's database (github.com/duckstation/chtdb) gathers them: a file per game, named after its serial (and the hash of its build where builds differ), patches (154 games: draw distance, 60 fps, widescreen) apart from cheats (4497 games). Its codes are their authors' and it grants no licence to pass them on: Texel ships none.

- **Fetched with the DATs.** The server downloads the database (a zip of about 4 MB) into its cache when it refreshes the DATs, again when its ETag changes, and serves each PlayStation game its codes, parsed (`codes.rs`, `texel_ps1::cheats::file`); for a serial with files per build, the one whose hash matches the disc's (DuckStation's: XXH64, seed 0x4242D00C, of the boot executable's path and contents, the primary volume descriptor and track 1's length), and none rather than another build's.
- **A GameShark interpreter** in the core (`cheats`), following the database's description of the format: writes, increments, bit operations, conditionals on the next code and on blocks (up to `00000000 FFFF`), serial repeaters, block writes, writes with restore (put back when the code is turned off), find and replace, the 256 cheat registers and their conditionals, button jokers. Codes run once a frame, at its end (or start), in order, writing RAM through the bus (compiled code sees the writes). Of the database's 63525 codes, 38 are refused (malformed, or the vague "all codes on/off").
- **What patches need.** 80 patches make the CPU faster (most 60 fps ones, and draw distance: Driver 2's to 300%, Gran Turismo 2's to 325%): the peripherals then see fewer cycles for the CPU's (`Bus::set_overclock`; the next event's deadline, in the CPU's cycles, grows the same), compiled code unchanged. 12 need the 8 MiB of RAM development consoles had: RAM's size is a runtime value (its mask in the bus, DMA and compiled blocks, which are dropped when it changes), save states keeping it. Some draw 16:9: the picture is then shown so, without the GTE's widescreen if they ask.
- **In the player**, the Codes button lists the game's patches and cheats (by group, with their choices: a list or a range), each opt-in; none is remembered: they are all off when a game starts, and when the disc changes (each disc has its own codes, those of the disc before are turned off). The set enabled goes to the emulation worker, its settings first. Codes change what the game computes: a netplay room runs its host's (sent with the game), and they cannot change while it is open.
- **Checked**: compiled and interpreted consoles stay the same with a 200% CPU, 8 MiB of RAM and a code running.
- **Texel's own patches** (`crates/server/patches/`, under Texel's licence: a file per game, named after it, which lists the serials it is for in a `; Serials:` line, read at build time) are listed with the database's, for games it lacks: Driver 2 (Europe)'s draw distance, ported from the approach of the American release's patch (whose author's code is not copied: the routine is Texel's), found in the European executable by its instructions (the same routines, 8 bytes earlier) and checked in Chicago: buildings appear about 16 cells away rather than 7. Then patches the American or Spanish releases of the library's PAL games had: Spyro the Dragon (50 fps, its nine frame waits and its time step found by what they do, the speed checked against an unpatched run; widescreen through a three-instruction routine squeezing the camera's matrix; the terrain's distance subdivision off) and Spyro: Year of the Dragon (widescreen). Not ported: Dragon Ball: Final Bout's widescreen and Driver's and Driver 2's NTSC mode, whose codes change data (scales, display settings) that their lines alone do not identify in other builds.


## D68. Netplay rollback, behind an administrators' setting

*Since D196, each room's host chooses it, not the administrators.*

Lockstep netplay waits for every player's input before each frame, so it delays inputs by the round trip through the server (one way from each player): 3 to 5 frames between two remote players. Rollback hides that delay instead: each member runs the next frame at once, predicting the inputs not there yet (each player's last one, Analog presses not repeated), keeps the machine's state before every frame, and when an input arrives that differs from its prediction, goes back to that frame and runs the frames since again.

- **Off by default.** An administrators' setting (`settings`: a table, a row per setting, read at start, `GET`/`PUT /api/admin/settings`, a switch in the administration page) turns it on for rooms opened from then on; a room keeps its mode for its life (sent in `welcome`), so members never mix them.
- **Rewind states in the core** (`texel_ps1::rewind`): saving and loading take under a millisecond each (0.77 and 0.72 ms in WebAssembly, Tekken 3). RAM, VRAM, sound RAM and the memory cards are copied as they are; the rest goes through the save states' own serialisation, with those buffers left out (`rewind::big`), which keeps both alike. Going back keeps what is not the machine's own: the compiled code (RAM and the instruction cache are restored in place, as compiled code holds their addresses; pages whose bytes changed count a write, so compiled blocks there are checked again), the scaled renderers' VRAM (the frames run again draw over the dropped ones: games redraw each frame), the samples not taken yet.
- **In the session** (`netplay.ts`): input delay at most 2 frames; at most 8 frames run on predictions (states kept in a ring of 10), past which it waits as lockstep does; the frames run again are not heard (the predicted ones were). Members keep in step: each input carries its sender's frame, and a member that runs more than 1.5 frames ahead of the players (by their round trips) lets a frame go by, at most one in 4. Checksums (every 120 frames) and states sent to others are of the last frame every input of which is known: a member sending its state goes back to it, saves it, and runs the frames since again.
- **Checked** (`scripts/check-ps1-rollback.mjs`): a console learning inputs 4 or 8 frames late and going back on every misprediction stays the same as one running them as they come (Tekken 3, 3000 frames, over 330 rollbacks), compiled against compiled and against the interpreter.

## D69. Netplay inputs as datagrams, over WebTransport

*Since D196, each room's host chooses it, not the administrators.*

Netplay's messages go over a WebSocket, so TCP: a lost packet holds back everything after it until it is sent again, after duplicate acknowledgements (about 60 ms at best) or a retransmission timeout (200 ms or more). With an input every frame, on Wi-Fi or a mobile network, that is a stall now and then in lockstep, a long correction in rollback. Datagrams are neither sent again nor held back.

- **Through the server**, as the WebSocket: WebTransport (HTTP/3 over QUIC) between each browser and Texel (`webtransport.rs`, the `wtransport` crate), so the members' addresses stay hidden from each other, and no TURN server is needed. (Direct connections, WebRTC, would shorten the path only for players near each other and far from the server; perhaps later.)
- **Redundant, and on top**: each member sends a datagram a frame carrying its last 8 inputs (about 130 bytes), so one lost is covered by the next; the WebSocket still carries every input too, and the first copy to arrive counts. Nothing depends on a datagram arriving: a browser without WebTransport, or a network blocking UDP, plays as before. The server forwards a datagram to the room's other members with a session (sender stamped, as binary messages), never to one member alone.
- **A real certificate**: browsers accept the endpoint's certificate as any site's (not `serverCertificateHashes`, which needs short-lived self-signed ones, renewed and handed out). Texel reads a PEM certificate and key (e.g. cert-manager's, for the Ingress's name) and reads them again when they change, for new sessions; it listens on its own UDP port (`TEXEL_WEBTRANSPORT_LISTEN`), which a load balancer may expose as 443 (`TEXEL_WEBTRANSPORT_PORT`).
- **Behind an administrators' setting**, off by default; the administration page says when the server does not listen. A member gets a token for its session in the room's `welcome` (only then, and only when on), and opens it at the page's host name and that port.
- **Checked**: a server test opens two members' sessions over QUIC (a self-signed certificate, a client without validation): a datagram from one reaches the other, stamped; a token that is no member's is refused.

## D70. The EE's compiled blocks in batches, compiled in the background

The EE's compiler gave the browser one WebAssembly module per block. A browser's costs are per module: Firefox's grow with their number, and the PlayStation's compiler, which did the same, made Firefox crawl and run out of memory past about 16000 modules (D63). Jak and Daxter compiles about 54000 blocks in its first seconds in the jungle.

- **64 blocks to a module**, as the PlayStation's (`batch`): hot blocks are compiled to function bodies and queued; the queue goes to the browser when 64 are in it, and at the end of each frame. About 850 modules for Jak rather than 54000.
- **Compiled in the background** (`WebAssembly.compile`), so a frame no longer waits for the browser's compiler: until its module is ready, a block stays interpreted (it runs the same either way). A block whose code is written meanwhile is dropped when its module arrives: its lines are watched from when it is queued, and a ticket tells it from a later compilation of the same address.
- **1024 new blocks a frame at most** (the PlayStation's 256 would take Jak's 54000 four seconds to compile; at 1024, its first ten seconds in the jungle run at 12.0 frames per second rather than 11.1, and 11.3 before the batches, in Node).
- **Checked**: Jak's jungle, compiled and interpreted, the same for 10 seconds of console time.

## D71. The DualShock 2's pressure-sensitive buttons

The PS2 used the PlayStation's DualShock, which has no pressures: a game asking for them (command 0x4F, with a mask of the poll's bytes it wants) got nothing it understood, and some games refuse to start then.

- **A DualShock 2 around the DualShock** (`dualshock2.rs`): it answers the commands the DualShock 2 adds in configuration mode (0x40, 0x41: the poll's bytes, 0x4F: choose them) and polls in pressure mode (mode 0x79: the buttons, the sticks, then twelve pressures, those the mask chose), and lets the DualShock see every byte, so rumble, modes and configuration work as before. Setting the mode, or the Analog button, ends pressure mode.
- **Pressures from the buttons**: 255 pressed, 0 not; keyboards and most gamepads' face buttons have nothing in between. A game reading how hard a button is pressed sees it fully pressed.
- **Save states**: the DualShock is serialised as before, and the PlayStation's states are unchanged; the PS2's format 3 adds the two masks after the machine, and format 2's states still load, pressures off.

## D72. A USB host controller, with nothing plugged in

A survey of a library of 46 PS2 games (each booted headless for a minute of console time) found ten stopping at the same point: right after loading Sony's USB driver (`USBD.IRX`), for keyboards, cameras, headsets and the like, which they load whether or not one is plugged in. The driver resets the IOP's USB host controller (bit HCR of HcCommandStatus) and waits for the bit to clear; with no controller, the register read back as written, the driver's start never returned, and the game waited for its module forever, showing nothing.

- **An OHCI controller** (`usb.rs`, the Open Host Controller Interface's registers at 0x1F801600, as its specification describes them): a reset done at once, its registers at their defaults; frames counted while it is operational (one a millisecond, the number written to the HCCA as the controller would); its interrupts (start of frame, frame number overflow) raised on the IOP's line 22 when enabled.
- **Nothing plugged in**: a root hub of two powered ports, no device on either, so the driver queues no transfer and the controller walks no list. A device (a keyboard, say) would need the lists walked; not done.
- **Save states**: the controller's registers are saved after the machine (format 4), older states load with it reset.
- **Checked**: the ten games (Ace Combat: Distant Thunder, Enthusia, Kya, Midnight Club II and 3, PES 2009, Yetisports, Killzone, TOCA Race Driver 2 and 3) now get past the driver and run their own code; seven show pictures in their first minute (the others: a movie file not found, a module failing to load, nothing drawn yet: separate causes).

## D73. A fast boot gives the game the browser's system configuration

On a console, the browser (OSDSYS) reads the system configuration (language, screen shape, time zone) from the EEPROM when it starts, and hands it to the kernel (`SetOsdConfigParam`), from which games read it (`GetOsdConfigParam`). A fast boot (D31) goes from EELOAD to the game without the browser: the kernel's configuration stayed zero, which reads as Japanese, and European games that follow the console's language (Jak II, Jak 3) spoke Japanese.

- **After a fast boot**, the EE answers the game's `GetOsdConfigParam` (syscall 0x4B) itself, with the configuration a new console of the BIOS's region has: English outside Japan, Japanese in Japan, 4:3, configuration version 1. A game setting the configuration (`SetOsdConfigParam`) leaves it to the kernel from then on. Booting through the browser is unchanged: the kernel answers.
- Compiled blocks end at a SYSCALL and leave it to the interpreter, so both run the same.
- Saved after the machine (format 4).
- Another language than English (the user's) would be a setting: not yet.

## D74. The screen stays on while a game runs

Operating systems dim, lock or sleep after a while without input, and a gamepad is not input to them (only keyboards and mice are): players with a gamepad saw the screen lock in the middle of a game.

- **A screen wake lock** (the Screen Wake Lock API, `wake.ts`) is held while a game runs, released while it is paused and when it stops. The browser drops it when the page is hidden (the player pauses then); it is taken again when the game runs again.
- Where the API is missing or the lock refused (an old browser, a page not served securely, a battery saver), the system's timers apply, and the console says so.

## D75. MAX and MINI keep their operands' bits

VU programs load small integers into vector registers with MAX and MINI: `MAXi.x vf1, vf0` with the I register set to 3 puts 3 in vf1.x, a GIF tag's loop count, for instance. As floats, such values are denormals; the console's MAX and MINI compare the registers as sign-magnitude integers and copy the chosen operand's bits as they are, so the integer survives. Texel computed them as floats, its denormals read as zero by the PS2's float rules, so the integers became 0. Tekken 5 builds every 3D packet's GIF tag that way: its loop counts were 0, the GS read the rest of the packets as tags, 98% of the vertices landed at the origin, and the screen stayed black.

- **The interpreter and the compiler** both compare the raw bits as sign-magnitude integers (`vu::order_key`: -0 and +0 equal, ties giving the second operand as before) and select the raw bits: denormals, and the largest exponent, kept as they are. The compiler loads MAX and MINI's operands unsanitized, and compares with WebAssembly's integer comparisons.
- **Checked**: a test of the idiom (MAXi with I = 3; MINI against a negative denormal; -0 against +0); Jak's jungle, VU1 compiled and interpreted, the same for 10 seconds; Tekken 5's packets well formed (none of program 0x25's vertices off the screen, 98% before), and it reaches a dialog from boot rather than a black screen.
- Found with a VIF1 watch for the boot example (`VIFWATCH`), which showed the game's uploads faithful, and a decoding of the program's run.

## D76. Path 3 waits while masked, and GIF_STAT says so

Games keep texture uploads (path 3, the GIF's DMA) from slipping between VU1's packets by masking path 3: VIF1's MSKPATH3, or GIF_MODE's M3R. They then check GIF_STAT: Burnout 3 masks path 3, waits for GIF_STAT's M3P, starts the upload, and waits for its data to show in the GIF's FIFO before unmasking. Texel had no GIF_STAT (reads gave 0) and ignored MSKPATH3: Burnout 3 waited forever, black.

- **GIF_STAT** reports M3R and IMT (from GIF_MODE) and M3P (VIF1's MSKPATH3, which VIF1 now records).
- **Path 3 waits while masked**: its DMA stays started without moving data, GIF_STAT showing it queued (IP3, P3Q) and the FIFO full of it (FQC, at most 16 quadwords); it runs when the mask is lifted (VIF1's MSKPATH3 by DMA or FIFO, or GIF_MODE written).
- **A mask a VIF1 DMA list left on** does not hold an upload started after the list. VIF1 runs its lists at once here; on the console the list would still be running, the upload going before it reaches the mask. SSX on Tour ends a list masking path 3, starts an upload and waits for it before the next list, which unmasks it: held, it waited forever. A mask the EE writes to VIF1's FIFO holds, as on the console (Burnout 3's).
- Otherwise transfers still end at once: no active path, an empty FIFO.
- **Checked**: tests of both masks, of the wait, and of a list's mask; Burnout 3 now draws its loading screen, SSX on Tour as before.

## D77. An expansion bay with nothing plugged in

Games with online modes load the expansion bay's driver (DEV9) and the network adapter's: DEV9 reads the bay's revision (the halfword at IOP 0x1F80146E) and, unknown, unloads, so the network modules depending on it fail to load (-200), and some games wait for them (Midnight Club II said "dev9: unknown dev9 hardware"). Texel read 0 there.

- **The bay's revision** says 0x30, a bay (every model but the first Japanese ones, which had PCMCIA, 0x2x); its device's registers (the network adapter's SPEED chip) read 0: nothing plugged in. DEV9 loads ("CXD9611 detected"), and the network driver fails cleanly (-3), as on a console without an adapter.
- No network adapter is emulated.

## D78. The memory FIFO

The EE's DMA has a memory FIFO (D_CTRL's MFD): the scratchpad's channel (8) writes into a ring buffer in RAM (D_RBOR, its size a mask in D_RBSR), and a drain channel (VIF1 or the GIF) follows a source chain whose tags and data are in the ring, its addresses wrapping, and stalls when it catches up with what was written. Games stream their geometry that way, and wait for the drain's TADR to show room (Tekken 4, Midnight Club II): Texel had no ring, so they waited forever, black.

- **The scratchpad's channel**, with the memory FIFO on, writes into the ring, its address wrapping; when it is done, a started drain goes on.
- **The drain** reads its tags and their data in the ring: addresses that follow a tag (its data, the next tag) wrap however far past the end they land; a tag's own pointers (a REF's data) are taken as they are, a NEXT's wrapped if in the ring. It stalls when its TADR reaches the scratchpad channel's address (MFIFO empty: D_STAT bit 14, which can raise INT1), its DMA still started.
- **Checked**: tests of a drain catching up and of wrapping at the ring's end; Tekken 4 reaches its memory-card prompt, Midnight Club II its intro (whose movie then stops: another matter).

## D79. The IOP's DMA registers take halfwords

The IOP's sound library writes an SPU2 channel's BCR as two halfwords: the block size (16 words) once, then the block count before each transfer. Texel stored each write as the whole register, so the count's write cleared the size, and every sound transfer moved a sixteenth of its data (768 bytes rather than 12 KiB). Movie players feed their sound in such halves and time the picture by them: GTA III's sound ran sixteen times too fast, and its movies dropped pictures to keep up.

- **Partial writes** (bytes, halfwords) to the IOP's DMA registers keep the bytes they do not cover. A channel starts on a write of CHCR's start bit, as before.
- **Checked**: a test of BCR written in halves and of CHCR's halves; GTA III's movie sound plays at 12 KiB per transfer, its halves alternating every 64 ms of console time.

## D80. PAL timing

Texel ran every PS2 game at NTSC timing: 60 frames a second, 262 lines. PAL games set the GS's CRTC for 50 (SYNCV: 625 half-lines a field, against NTSC's 525), and pace themselves by the vertical blanks: GTA III's movies, timed by their sound at the real pace and shown at the vertical blanks, judged their pictures late and skipped ahead by whole GOPs, searching the stream byte by byte.

- **The bus takes its timing from SYNCV**: 625 half-lines make PAL, 50 frames a second, 15,625 lines a second, the vertical blank from line 288; anything else keeps NTSC's values as before (the BIOS starts at NTSC's).
- **The web build** steps a frame of the game's timing (`runFrame`), and `isPal` follows the game: the page paces 50 frames a second once it is PAL, and its status says so.
- **Checked**: a test of SYNCV's two settings and of 50 vertical blanks a second; GTA III's movies decode 25 pictures a second, without a skip.

## D81. A restarted chain ends as its tag said

A DMA channel in chain mode keeps its last tag's upper half in CHCR. Started again with data left (QWC), it moves that data, then ends if the tag was an end tag (a source chain's REFE or END, a destination chain's END), or asked for an interrupt with TIE set; it reads the next tag otherwise. Texel always read the next tag. GTA III feeds the IPU from a ring of REF tags, a REFE marking the newest data, and restarts the channel inside that block after each picture's colour conversion, with CHCR's tag saying REFE: the channel ran on through the ring's stale tags into last lap's data, and the movies broke into blocks once the IPU caught up with the disc.

- **A chain started with QWC left** ends after it when CHCR's tag says so; with QWC 0 it reads a tag first, as before.
- **Checked**: a test restarting a source chain with each kind of tag; GTA III's intro movies play to the end (30 seconds of console time) without an IPU error, where there were 49.
- Found with traces of the drive's commands, the IOP's transfers, the IPU's input stream and channel 4's tags (`CDVDREADS`, `IPUTRACE`, `IPUWATCH` in the boot example), and a comparison with the movie files' video.

## D82. A running channel's CHCR takes STR alone

While an EE DMA channel runs (STR set), a write to its CHCR changes STR alone: the mode, the direction and the last tag's half stay, as the console's manual has it (the other fields are written while the channel is stopped). Sony's movie library has the game stop the IPU's input with CHCR = 1, read CHCR back, use the IPU for a colour conversion, and restart with what it read: the chain goes on from its last tag. Texel took the whole value, so the restart was a normal transfer, ending with the block under way: Midnight Club II's movies lost the next tag's video (the start of their ring, after the wrap), the IPU decoded the wrong data, and the movie froze.

- **A write to a running channel's CHCR** takes its STR bit alone (stopping it, or nothing); a stopped channel's takes the whole value, as before.
- **Checked**: a test stopping a running chain; Midnight Club II's intro movies play to the end (25 seconds of console time, 30 pictures a second) without an IPU error, where they froze after four seconds; GTA III's as before.
- Found by logging, with the IPU's trace, what started and stopped channel 4 and the IPU's commands, each with the EE instruction that wrote it, and reading the movie library's code there.

## D83. Interpolated Z stays within the triangle's

The software GS interpolates a triangle's Z in floats and truncates it. A flat Z (every vertex 0xFFFFFE) came out 0xFFFFFD in places, a hair under, and failed a GEQUAL test against the 0xFFFFFE a neighbour had written: GTA Liberty City Stories draws its text as quads at one Z, each glyph's overlapping the last by a few pixels, and every glyph lost that strip (the GPU GS, exact, drew them whole).

- **Z is clamped to the range of the triangle's vertices** before truncating: a flat Z is exact, and no interpolated Z leaves the triangle's.
- **Checked**: a test of two overlapping quads at one Z with GEQUAL (failing before); Liberty City Stories' memory card message as the GPU GS draws it.
- Found by drawing the game with both GSes (`compare` in `crates/ps2-gpu`): the font in GS memory was whole (`TEXDUMP` in the boot example), the GPU's text too.

## D84. Bilinear filtering in the software GS

The GS filters textures as TEX1 says: the level of detail is K (LCM set) or log2(1/Q)·2^L + K; at or under 0 the magnifying filter applies (MMAG), above it the minifying one (MMIN). Texel had only nearest. Text, menus and full-screen copies shown smaller or larger than their textures are drawn bilinear by most games: Liberty City Stories draws its small text from its large font, filtered.

- **Bilinear** (MMAG 1; MMIN 1, 4 or 5): the four texels around (u − ½, v − ½), weighted in sixteenths as the GS does, each wrapped and looked up in the CLUT before blending, alpha too.
- **Mipmaps** are not drawn: MMIN's mipmapping modes filter the base level as their names say (linear or nearest).
- **The GPU GS filters the same way** (TEX1's fields travel in the primitive's flags word). Both floor the weights' coordinates with a slack of 1/64 of a sixteenth, so that a coordinate a hair under a sixteenth by float rounding (f32 on the GPU, f64 in software) weighs the same in both.
- **Checked**: a test magnifying a two-texel texture both ways; the GPU tests draw filtered sprites (magnified and shrunk) and a triangle whose Q varies (both filters), memories equal to the software GS's.

## D85. VIF STAT's INT bit

A VIFcode with its IRQ bit sets STAT's INT (bit 11) as well as raising the VIF's interrupt; FBRST's STC (or RST) clears it. Texel raised the interrupt only. Tekken 5 builds its GS uploads as DMA chains that the GIF runs after a pause: the chain stops at a tag asking for an interrupt and goes on once two callbacks have each set a flag, the GIF's (its DMA interrupt) and VIF1's. VIF1's callback sets its flag only if VIF1's STAT has INT: it never did, the GIF never went on, and the uploads queued after the pause (its dialogs' font and palette) never reached the GS: the dialogs were empty boxes.

- **STAT's INT** is set by a code with its IRQ bit, read in VIF0's and VIF1's STAT, cleared by FBRST's STC or RST. Not in save states (their format is positional; handlers clear it at once).
- **The stall is not emulated**: on the console, VIF1 waits after such a code until STC; here it goes on.
- **Checked**: a test of INT and STC; Tekken 5's memory card dialog uploads its font every frame and shows its text (part of it garbled: the game's own glyph coordinates, both GSes drawing it the same).
- Found with a value watch (the EE instruction storing a value), a breakpoint printing the EE's registers, and the chain tags a channel reads (`VALUEWATCH`, `BREAK`/`BREAKIF`, `TAGWATCH` in the boot example), and reading the game's code there.

## D86. VU stalls count toward Q's latency

The VUs stall an instruction that reads a VF register before the instruction writing it is done: four cycles for an FMAC's result (an upper instruction) or a lower instruction's VF write (LQ, MOVE, MFIR...). Texel computes results at once and ran every instruction in one cycle, so the stalls never happened; harmless, but for Q: DIV, SQRT and RSQRT deliver it after a latency in cycles, stalls included. Tekken 5's glyph program divides by a vertex's W six instructions before using Q, counting on two stalls between to make the seven cycles: without them it used the previous Q, its first vertex's Z overflowed to the far plane, and the depth test cut the next glyph along the triangle's diagonal (its text garbled at the start of each line).

- **The interpreter and the compiler** both note, for each VF register, when its pending result is ready and which lanes it writes; an instruction pair reading those lanes sooner stalls till then, Q's latency going on meanwhile. The compiler emits the same checks (the registers each pair reads known when compiling, the times kept in the VU's state).
- **Only Q counts the stalls**: the flags' four-instruction delay is still counted in instructions.
- **Checked**: a test of a stall between a DIV and its MULQ; Tekken 5's dialog text whole; the compiler matching the interpreter on Tekken 5 and on Jak's jungle (`check-ps2-vu.mjs`, every second the same).

## D87. The build in the pages' footer

Every page's footer says which commit the app was built from, linked to it on GitHub, and "with local changes" when the tree had uncommitted ones: to tell which build a browser runs.

- **At build time** (`scripts/build-env.sh`, run by `pnpm run build`): Vite's environment gets the commit (`TEXEL_COMMIT`, else git's HEAD), whether the tree had changes, and the repository (`TEXEL_REPOSITORY`, else the project's). No Node types in the project: the script passes them, not the Vite config.
- **The image** is built without `.git`: its web stage takes `TEXEL_COMMIT` and `TEXEL_REPOSITORY` as build arguments, which CI sets from the run.

## D88. Fewer, longer compiled blocks

Spyro the Dragon slowed down in heavy scenes on an Apple M1 (Linux, Firefox, no WebGPU): its emulation took 10 ms a frame on average, but often over 30 at worst, against a PAL frame's 20. The status line now says so: the second's emulation time per frame, on average and at most, against the frame's budget. In profiles, a third of the emulation went to going from one compiled block to the next, against a seventh to the blocks themselves; and the slowest frames were those with new code to compile.

- **Blocks start where blocks start.** The compiler was asked before every instruction the interpreter ran, so code not compiled yet started a block at each of its instructions: those compiled, mostly never run again, were dropped as RAM changed. It is now asked after a jump, a branch or a compiled block only. Spyro compiles 10,254 blocks instead of 42,800, and drops 115 instead of 2,168; in Firefox, its slowest frame went from 126 ms to 19.
- **Blocks go on after conditional branches**, as when not taken, and leave when they are: a block ends at a jump (J, JAL, JR, JALR), at a branch back to its start (a loop, run inside the block as before), or after 64 instructions. Blocks run 7.3 instructions on average instead of 6.1.
- **Chained**: after a compiled block, the next one runs at once while the peripherals have nothing due and the frame is not over, as the frame's loop would have run it, without going through it.
- **Measured** in Firefox on the development machine, Spyro the Dragon for 120 s: 4.65 ms a frame on average to 4.43, the 99th percentile from 11.1 to 10.7. Compiled and interpreted consoles stay the same (`check-ps1-compiler.mjs`, 60 s each of Spyro the Dragon, Spyro: Year of the Dragon, Crash Bandicoot, CTR and Tekken 3).
- **What is left**: a quarter of a heavy frame draws the native picture, in the emulation worker even with a drawing worker (D40): games read it back, the drawing worker's textures come from it, and the GPU's drawing time is counted from the pixels it draws.

## D89. The native resolution drawn in the drawing worker too

With a drawing worker (D40), the emulation worker still drew every primitive at native resolution: games read VRAM back, the drawing worker's textures came from it, and the GPU's drawing time is counted from the pixels drawn. That was a quarter of a heavy frame's emulation (Spyro the Dragon, profiled), on the one core emulation has.

- **Drawn there.** Each primitive is recorded for the native VRAM too (without precise geometry, as drawn here before), then for the scaled one; at native resolution the same command serves both, but for precise triangles. The drawing worker draws the first into a native VRAM of its own, its textures read from it; fills, copies and CPU to VRAM transfers change it too, their masks checked there. The emulation worker only counts the pixels each primitive covers, with the same row solve as the drawing (`span`), so the GPU's timing is unchanged.
- **Triangles as vertices.** Encoding the recording (postcard) grew from 1.5% of a heavy frame to 13% when it held every triangle's spans twice (252 KiB a frame, 115 before): a native triangle is recorded as its vertices and drawing area instead (`Command::Vertices`), set up where it is drawn, with the same code.
- **Fetched back when read.** The emulation worker's VRAM falls behind. When something reads it (the game, through GPUREAD or DMA; a save state; a checksum; a rollback's state), the core calls back to the page (`setDrawingDeferred`), which sends the drawing worker what it has not drawn yet and waits on shared memory (`Atomics.wait`) for its native VRAM. In Firefox, Spyro the Dragon read it once in 120 s, in 1.5 ms.
- **Not in netplay rooms**: rollback keeps the machine every frame. It starts once the drawing worker is up, after an upload of the whole VRAM, and survives resets and loaded states.
- **Checked**: a test drawing the same scene both ways at 1× and 2× with precise geometry (textures with masked texels, shaded, textured and precise triangles, a semi-transparent quad, a rectangle, a line, a fill, a masked copy and transfer, VRAM read back mid-way), comparing the GPU's timing, VRAM and the scaled pictures; and `check-ps1-deferred.mjs`, which runs a game both ways and compares the machines' state and the pictures every second: Spyro the Dragon for 130 s, Spyro: Year of the Dragon, Crash Bandicoot, CTR, Driver and Tekken 3 for 60 s, at 1× with precise geometry and at 2×.
- **Measured** in Firefox on the development machine, Spyro the Dragon for 120 s at 1× with precise geometry, the drawing in a worker of its own: 4.31 ms a frame on average to 3.74, the 90th percentile from 8.6 to 7.4, the 99th from 10.3 to 9.0; the heaviest seconds from 6.8 to 6.5, where the CPU is most of what is left.

## D90. Dual-layer DVDs

Midnight Club 3: DUB Edition Remix is a dual-layer DVD: its movies (`\VIDEO\ROCKSTAR.PSS`, …) are in the second layer's file system only, and the drive described every DVD as single-layer, so the game could not open them and skipped them. Its CDVDMAN (from its IOP update image, IOPRP280.IMG; the BIOS's has no layers) reads the layers from the table of contents.

- **The break**: Redump's images hold both layers in a row and do not record where the second starts. Its volume descriptor (`CD001`) sits where the first layer's volume ends (its size in the first descriptor), and its volume 16 sectors before. CDVDMAN takes the second layer's start from the table of contents (the first layer's last sector + 1) and asks for its sectors 16 before what it computes from it: the descriptor's sector is that start.
- **The table of contents** gives two layers with opposite track paths (byte 14: 0x30), so the sector numbers run on across both; DVD sectors' headers carry their layer (bit 0 of their first byte).
- **Only that disc** in the library is dual-layer (8.5 GB): other DVDs' tables of contents are as before.

## D91. A VIFcode's IRQ bit stalls the VIF

007: Nightfire stayed black: its movie player sends each frame as a VIF1 chain whose codes carry their IRQ bit, and its VIF1 interrupt handler, run once per such code, writes the next GS registers, starts the next GIF chunk, sets the frame's status when its lists are done, then lifts the stall (FBRST's STC). The VIF went on without stalling: the interrupts merged into one, the handler ran once, and the game waited for the frame's status forever.

- **The stall**: a code with its IRQ bit raises the interrupt and sets STAT's INT (D85), as before, and stalls the VIF once the code and its data are done (STAT's VIS, bit 10); ERR's MII masks both. The words given meanwhile wait in the VIF (its FIFO); its DMA channel stops between quadwords. STC lifts the stall: the words held go first, then the chain goes on. RST drops them.
- **VU1 elsewhere** (D57): the engine's VIF1 gets the words the EE side's took, in one go, and does not stall itself.
- **Not in save states**, like INT (their format is positional): handlers lift a stall at once, a state saved during one is unlikely.
- **Nightfire** now shows its language choice, the MGM movie, its title and the first mission's loading screen.

## D92. Macro-mode divisions land at once

Jak II and Jak 3 drew a streak from each text line's first glyph to the screen's top left. Their text is built on the EE with VU0 macro instructions and sent through path 2: a VDIV, then a VMULQ by Q a few COP2 instructions later. Macro mode counted nothing down: a division's Q landed at the next division, VWAITQ or microprogram, so each VMULQ took the previous division's result. Within a glyph its vertices share their depth and Q, which hid it; a line's first vertex took a Q from elsewhere.

- **Interlocked**: the EE's COP2 instructions wait for a result they read, so in macro mode VDIV, VSQRT and VRSQRT give Q at once (to VU0's microprograms too). Microprograms keep the latencies and stalls of D86.
- **Found with** the runner's `PROBE=x,y` (the triangles drawn over a pixel: the streak's, with its vertices' depth), then `VALUEWATCH` on its x for the EE instruction storing it.

## D93. The top-left rule, the right way round

Jak and Daxter's sea showed a black grid: the game renders its water texture as 4×4-pixel quads, and each lost its left column and top row. Both GSes (the software one and the GPU one's triangle setup) applied the GS's top-left rule backwards: with the edges oriented so the inside is positive (y down), a left edge goes up and a top edge goes right, and those are the ones whose pixels belong to the triangle; they had kept the bottom and right ones instead.

- **Unseen** where meshes share edges (each pixel still went to one of the two triangles); seen where quads abut without sharing (render-to-texture grids, sprites made of triangles), and as a one-pixel shift of every triangle.
- **Checked** by a test drawing two abutting quads of two triangles each, both windings: they tile exactly.
- **Found with** `PROBE` (the sea's triangles sample a 128×128 texture), `TEXDUMP` of that texture (each quad's first column and row black), then the rule turned round: the texture tiles.
- **Not a bug**: the black sky in Jak and Daxter's demo at 40 s is one frame between scenes; its frame buffers have the sky the frame after.

## D94. Path 3 shows under way for the rest of its slice

Spyro: A Hero's Tail stopped after its intro movies: its VIF1 interrupt handler starts a path 3 transfer (GIF DMA), then waits for GIF_STAT to show it under way (OPH, bit 9, then APATH, bits 10-11) before letting VIF1 go on. The GIF's DMA moves its data at once here, so GIF_STAT never showed it, and the handler spun forever.

- **For the rest of the slice**: once path 3 has moved data, GIF_STAT shows OPH and APATH 3 until the slice ends (512 EE cycles at most); the channel still completes at once. A handler reading GIF_STAT right after its start sees the transfer; code waiting for everything to be idle (the same game polls VIF0, the GIF, VIF1, VU1 and APATH) waits a slice at most.
- **Not for the transfer's time**: GIF_STAT busy for two EE cycles a quadword, with or without the channel's completion deferred as long, made the game stop earlier, after its first movie, every thread asleep; not understood yet, so the shorter window.
- **Spyro: A Hero's Tail** now plays its intro and reaches its main menu (`READWATCH=10003020` shows its handlers seeing 0xE00).

## D95. The SPU2 writes its outputs to sound memory

Yetisports and Burnout 3 stopped once RenderWare Audio (RWA.IRX) was loaded, black or loading. RWA sets core 0's IRQA to 0x400 with its interrupt on, and waits for that interrupt as its tick; nothing ever reached 0x400, so it never came, and the game waited for its audio.

- **The outputs**: each sample, each core writes its dry output (left, right) and voices 1 and 3's to sound memory, a halfword in each of four areas of 512 halfwords that it goes round (core 0 from 0x400, 0x600, 0x800 and 0xA00; core 1 from 0xC00). These writes reach IRQA as any access does: at 0x400, an interrupt every 512 samples, 94 a second.
- **Not in save states** (their format is positional): the position in the areas starts again at 0 when one is loaded, which only shifts the next lap.
- **Yetisports** now shows its logos, title, memory card check and its EyeToy error (no camera: the game needs one).
- **Found with** the runner's `IOPCALLS` (RWA set IRQA to 0x400 and installed an SPU2 interrupt handler; libsd's export numbers) and `SPU2=1` (the cores' ATTR, IRQA, ENDX, STATX and playing voices).

## D96. The VIFs' CODE register

Batman: Vengeance and Driver: Parallel Lines stayed black. Batman's interrupt handler lifts VIF1's stall (STC, D91), and counts a frame done, only when VIF1 is stalled, VIF1_CODE is its own marker (0x80800001: a NOP with its IRQ bit) and the GIF is idle; Parallel Lines reads VIF1_CODE all the time too. CODE read 0.

- **CODE** (VIF0 at 0x10003880, VIF1 at 0x10003C80): the last VIFcode, as the VIF took it (the one it stalls after, with its IRQ bit).
- **Batman: Vengeance** now shows its logos, language choice, title, name entry and main menu; **Driver: Parallel Lines** its intro movie, language choice and memory card dialog.
- **Found with** `ADDRWATCH` on the counters Batman's main loop waits on, then the code incrementing one; `READWATCH=10003c80` shows Parallel Lines' reads.

## D97. A GIF tag's PRIM field, in PACKED mode only

TOCA Race Driver 2's dialog text was a dot per character. Its text goes through path 2 in REGLIST packets: one sets PRIM (a textured sprite) and RGBAQ, the next sends each glyph's ST and XYZ2, with its tag's PRE bit set and a PRIM field of 0. The tag's PRIM went to PRIM, so every glyph was drawn as a point.

- **PRE applies to PACKED only**: in REGLIST and IMAGE mode the tag's PRIM field is ignored; PRIM keeps what the register list wrote.
- **TOCA Race Driver 2** now shows its memory card dialog's text and buttons.
- **Found with** the runner's `PROBE` (the dot was a point, PRIM 0: `PROBE` now records points too), `GSREG=0` (PRIM's values: 0x56 and 0, 14 times each) and `GIFTAGS=1` (the tags, by path).

## D98. The EE's performance counters count

Spyro: Enter the Dragonfly stayed black after its first loading screen: its main loop ran, drew its logos and legal text, and covered them with a fade sprite whose alpha never moved. Its fade advances by the frame's time step, and that step was 0: the game times its frames with the EE's performance counter PCR0 (MFPC), set up to count processor cycles (PCCR 0x80082036), and our counters only kept what was written to them.

- **PCR0 and PCR1** count, while PCCR's CTE bit is set, their event in the modes PCCR enables for each (EXL, kernel, supervisor, user; the counter's mode bits against Status at the time the cycles are counted).
- **Events**: processor cycles (1), and completed instructions (12, 13) as cycles, the EE here running one instruction a cycle; the others (issue details, cache and TLB misses, bus events) are not modelled and do not count. 16 is no event.
- **No overflow exception**: the counters wrap at 32 bits; none of the games looked at relies on the exception.
- **Spyro: Enter the Dragonfly** now shows its logos, legal screen, language choice and loading screens.
- **Found with** the runner's new `PCCOUNT=path` (how many times each EE instruction ran, to find the per-frame code) and `EERAM=path` (the EE's memory), `ADDRWATCH` on the fade sprite's alpha in its packet, then the fade object's fields (time left 2.5 s, rate -0.2 a second) and the global step (0.0). A patch known among emulator users for this game forces one of its functions' results instead.

## D99. The DualShock 2 says what it can send

MTV Pimp My Ride: Street Racing said "The Analog Controller (DUALSHOCK 2) is not detected" and would not go on. It asks the controller which of the poll's bytes it can send (command 0x41) before choosing any; ours answered with the bytes chosen so far (the buttons and sticks, 0x3F), which is what a DualShock without pressures says.

- **0x41, in analog mode**: all the bytes the controller can send (`FF FF 03`, then `00 00 5A`): the buttons, the sticks and the twelve pressures, whatever 0x4F chose. In digital mode, zeros as before.
- **0x44 keeps pressure mode when it keeps analog mode** (this refines D71): setting analog mode again (the game does, unlocked, after choosing the pressures) leaves the mask as it was; going to digital mode, or the Analog button, still ends it.
- **MTV Pimp My Ride** now checks the memory card and asks whether to go on without one; its polls are in pressure mode (0x79).
- **Found with** the runner's new `PADLOG=1` (the controllers' commands other than polls, in order): the game configured the controller three times, the third time without asking for pressures.

## D100. A stopped SPU2 transfer completes nothing

Sitting Ducks stopped on its second logo movie (LSF): the IPU waited for data the disc no longer sent. Its sound driver (ZnaSnd) plays a movie's sound with libsd's looping block transfer (sceSdBlockTrans, auto-DMA on core 0): between two movies it stops it (clearing DMA channel 4's start bit, ATTR's transfer mode and ADMAS), then starts it again. The stopped transfer still completed here: its pending completion (or the auto-DMA's) raised channel 4's interrupt, libsd's handler took it for the end of a half of its loop and started the next (as an ordinary transfer now, ADMAS being 0), and so on: channel 4 was always busy, libsd refused the new loop (it checks the channel first), the movie's sound never drained, its demuxer stopped reading, and the video starved.

- **Clearing a SPU2 channel's start bit** (4 or 7) stops it: its pending completion and auto-DMA are dropped, and no interrupt comes, as with a console's DMA controller stopped by software.
- **Also**: the IPU's variable-length codes decode from the last bits sent (a code is complete once its own bits are there; a lookup no longer waits for a table's longest code length beyond the end of a transfer), which removed the first of the stalls seen while finding this.
- **Sitting Ducks** now plays its logo movies, loads and shows its title and memory card question.
- **Found with** the runner's IPU line (the command the IPU waits in, its FIFO and both IPU DMA channels), `CDVDREADS=1` (now also after a state is loaded, with ADMAS writes among the reads and SPU2 transfers), `IOPCALLS=1` (libsd's block transfer calls: stop, stop, start, then its status polled for good) and the libsd code itself: its start returns -1 while channel 4 is busy.

## D101. IDEC stops at its start code's byte

Killzone's bonus disc showed GS memory where its menu's background belongs: it decodes the background with IDEC a slice at a time (BCLR to where the last slice ended, FDEC, IDEC, FDEC over the next start code), and 440 of its 454 IDECs failed.

- **The end of a slice**: IDEC found the start code as soon as 23 zero bits followed the last block, and stopped there, up to 7 bits before the start code's byte (the bits filling the last byte are zeros). The console's IPU stops at the start code itself, byte aligned (the EE User's Manual's IDEC notes); the game takes its next slice's position from there, so every slice after the first started a few bits early.
- **Also from the manual**: after the first macroblock, an address increment other than 1 ends the slice as an error.
- **Killzone's bonus disc** now shows its menu's background.
- **Found with** `IPUTRACE` (each IDEC's first bits: a macroblock type where a slice should start, but not always) and the IPU's chapter of Sony's EE User's Manual.

## D102. DI lands an instruction late

Jak X hung at boot, EELOAD waiting forever for an IOP that never got its reset. Its loader resets the IOP to ROM (leaving the EE's record of the IOP's command buffer at 0, as it does) and starts the game's decompressed boot program with ExecPS2. That program aborted at once ("dkernel: HookOrDie() error ... aborting", Exit(0x7F)), the kernel went back to EELOAD to start the system menu, and EELOAD's IOP reset went to address 0. HookOrDie refuses to run with Status.EIE clear, and the program's start-up code only enables interrupts after it: it relies on starting with EIE set.

- **The kernel's return to a new program** (after ExecPS2) runs `di`, then reads Status, sets its low bits and writes it back, then `eret`. With DI's write landing at once, the program started with EIE clear. On a console, DI's write lands after the next instruction: that instruction (the read of Status) still sees EIE set, and the write-back keeps it.
- **DI** now clears EIE after the next instruction (when allowed: kernel mode, an exception level, or EDI). That instruction always runs in the interpreter (compiled blocks stop after a DI and are not entered while one is pending), so compiled and interpreted code agree.
- **Jak X** now shows its publisher screen, language choice and Dolby screen; it then waits (its intro movie, next).
- **Found with** PCSX2 as a reference, run headless (its console output: the boot program talked to the IOP before EELOAD reset it), the runner's `BREAKRAM` (the EE's memory when `BREAK` is reached), `EIELOG` (each change of Status.EIE and the instruction making it), `SYSCALLS` (now with a1), and a throwaway experiment (keeping EIE at that one `di` let the game boot). PCSX2's recompiler delays DI by one instruction too, for the same games.

## D103. The IOP takes a cycle an instruction

Jak X went black after its Dolby screen and stayed so: its game loop asked the IOP to queue the "thx-intro" stream every frame, and the stream's first reads never came. Its sound and file module (OVERLRD2) had stopped mid-load: the ISO thread (priority 55) sat ready after a 200 µs `DelayThread` whose alarm had fired, and never ran again. The IOP was busy all the time with higher priorities: the game polls the controllers through DBCMAN's RPC server (priority 20) about 1,650 times a second while it waits, and the SIF's interrupts and commands of that traffic took the IOP's every cycle.

- **The IOP's time** was counted with the PlayStation's memory waits (5 cycles a load from RAM, 8 an instruction cache fill), about 4.3 cycles an instruction in the IOP kernel's interrupt paths. It is now one cycle an instruction, close to how PCSX2 counts it (Jak X plays there); the PlayStation keeps its own timing (`Cpu::step` still returns it). The PS2's IOP memory timings are not documented in what we have; the survey decides.
- **Jak X** now plays the THX logo and its intro movie (the IOP is busy 59% of the time over its first 70 s).
- **Found with** the runner's new `ARGLOG` (sceSifCallRpc's callers and arguments: the clients, their servers, the commands), `IOPTRACE` (the IOP's calls in order, by thread: the ISO thread's last `DelayThread`), `TIMERLOG` (the alarm's interrupt was raised and handled), `NOSAMPLE` (the IOP kernel's thread and alarm lists as the run ended: the ISO thread ready, the ready priorities' bitmap) and `IOPPCS` (no idle time left), and OpenGOAL's Jak 3 overlord (for how its stream requests become reads).

## D104. A normal-mode DMA with no quadwords moves 0x10000

Kya stopped on its publisher's logo movie: the movie faded out and the picture stayed. Its player feeds the IPU from a ring buffer, rounding what is left up to a quadword, and ends each movie with an FDEC of 32 bits past the stream's end code, which needs 32 more bits in the IPU. Of the five logo movies on the disc, the video streams of two (EDEN1 and EDEN3, the one played) are a whole number of quadwords long: nothing follows the end code. The player then starts channel 4 in normal mode with QWC 0, again and again; the channel did nothing, and the FDEC waited for ever.

- **On a console** (PCSX2's notes, from hardware tests; Sony's manual only says the transfer is unsuccessful), a channel started in normal mode with QWC 0 moves a quadword, its count wraps round to 0xFFFF, and it moves those too: 0x10000 in all. The ring's old contents reach the IPU, the FDEC ends, and the player stops the movie.
- **Channels** other than the SIF's (whose transfers here always read tags at QWC 0) now do so; QWC reads back as 16 bits.
- **Kya** now goes on to its title, menu and intro movie.
- **Found with** `IPUTRACE` (the stream's end), the movies demuxed from the disc (each video stream's length), PCSX2 headless (its console showed the movie ending) and its source (for the hardware's behaviour).

## D105. The GS draws mipmaps

The GS only ever sampled a texture's level 0: TEX1's MXL, MMIN's mipmap modes and the MIPTBP registers were ignored. Kya's menu (and many 3D scenes) draw with mipmaps: far textures sampled at level 0 alias badly.

- **The level of detail** (TEX1: `(log2(1/Q) << L) + K`, or K alone with LCM) chooses, as Sony's GS User's Manual describes: 0 or less, level 0 with the magnifying filter (MMAG); above, with MMIN 0 or 1, level 0 with the minifying filter; with MMIN 2 or 4, the nearest level (rounded), point or bilinear; with MMIN 3 or 5, levels m and m+1 blended by the LOD's fraction (in sixteenths, as bilinear weights), up to MXL.
- **Levels 1 to 6** take their base pointers and buffer widths from MIPTBP1 and MIPTBP2 (per context), half the size each, with the region clamp's bounds halved too. With TEX1's MTBA, writing TEX0 lays out levels 1 to 3 after level 0 (the manual's automatic base pointers, checked against its example).
- **Both GSes**: the software one and the GPU one (gs.wgsl; a primitive takes 72 words now, the levels' pointers in words 64 to 69, MXL in the flags), equal on all four mipmap modes (`mipmapped_triangles`). The GPU GS's dependency tracking counts all the levels' memory as read.
- **Kya's menu** is still wrong (stripes over its background): something else, open. Ruled out since: the depth test, the CLUT's timing, the VU's flag and division timing, the EFU (D106), the textures (right as drawn, `TEXSNAP`).

## D106. The EFU's results land in P after their latency

The VU's elementary function unit (ESADD to EEXP) put its result in P at once. In Sony's VU User's Manual, P has no interlock: each operation's result lands after its latency (ESADD 11 cycles; ERCPR, ESQRT and ESUM 12; ERSADD, ELENG and ERSQRT 18; ERLENG 24; ESIN 29; EEXP 44; the EATANs 54), an MFP before then reads the P before (the manual's WAITP example), WAITP waits for it, and a new EFU operation waits for the one under way.

- **P's pending result** now lands when its cycle comes (the interpreter's cycle count, stalls included, as for Q), at WAITP, at the next EFU operation, or when the program ends (so none outlives a program, nor goes into a save state).
- **The VU compiler** leaves MFP to the interpreter now, as it did the EFU and WAITP.
- **Found** looking into Kya's menu (not its cause).


## D107. Rollback spares the scaled renderers the frames nobody sees

With WebGPU, a PlayStation game in a rollback room could slow to a crawl while it ran fine alone. Each correction runs up to 8 frames again, and each was drawn scaled like a shown one: on the emulation thread with WebGPU (its commands set up and submitted there, the GPU drawing them at the resolution chosen, which WebGPU does not lower by itself), in the drawing worker without. Alone, nothing runs again. And the time those frames took was counted nowhere: the stats did not show it.

- **Held scaled drawing** (`Gpu::set_held`, `holdScaled`): the frames run again, but the last two, record nothing for the scaled VRAM. The native VRAM is drawn as ever (games read it, and it is the machine's state), and the area drawn meanwhile goes to the scaled VRAM when the hold ends, each native pixel a block (a `Write`, so both renderers take it as they are). The last two frames are drawn scaled: the picture shown next was drawn in the frame before it. What a correction costs the renderers is then two frames at most, not eight; detail drawn only in the held frames (a picture kept from one frame to the next) is at native resolution until drawn again.
- **Going back sends the native VRAM again** where it changed (`Gpu::restore_vram`): the renderers drew the frames dropped there, and kept what only those drew (a texture uploaded on a misprediction) in their scaled VRAM and in their copy of the native one, which textures are read from.
- **The input delay** goes up to 4 frames rather than 2 (it is the players' one-way delay, so only distant players reach it): fewer corrections, for at most 2 frames more delay.
- **The time spent running frames again** counts in the next frame's (the stats, and the resolution lowered while emulation lags, without WebGPU).

## D108. The IOP's code compiled, by the PlayStation's compiler

The IOP is the PlayStation's CPU (D24), so its code can go through the PlayStation's compiler (D63). The compiler is generic over its bus (`JitBus`); the IOP's (`IopBus`) is flat: a cycle an instruction (D103), and no loops fast-forwarded. Compiled and interpreted, the PS2 stays the same in Jak and Daxter's title fly-over (`check-ps2-compiler.mjs`), but it is not faster: about 12 frames per second either way (30 s, three rounds each).

- **RAM's writes counted.** A block's code is compared with RAM only after a write to its pages (as on the PlayStation): every writer of the IOP's RAM counts its writes (its stores, the CDVD's, SPU2's and SIO2's DMA, the SIF, the EE through its window at 0x1C000000), compiled stores their own.
- **Blocks one after the other**, to the end of the IOP's time slice (`run_chained`): nothing runs between its instructions.
- **Registers in locals.** A block loads the registers it uses on entry and writes back those it writes when it leaves; around an instruction the interpreter runs, those it reads, then those it writes.
- **The deadline, PlayStation:** checked when a block starts (each round of a loop) and after each instruction the interpreter runs, for the most cycles the instructions up to the next check may take (a miss of the instruction cache for each fetch, RAM's access time for each load). When the deadline may come among them, the block leaves there, and the interpreter runs them to the deadline exactly; a block that leaves before its first instruction counts as not run. **IOP:** after each instruction, against the deadline in a local: its slices are 64 instructions, and leaving ahead of the deadline sent 15% of them to the interpreter.
- **The instruction cache:** a fetch in the line of the instruction just before (compiled) hits, without its tag checked.
- **Why no gain:** the interpreter took about 6% of the time; compiled blocks take about 4%, and their dispatch (the map, the call into another module) about 1%. Its blocks average 6.7 instructions, so what each call costs outweighs what it runs. V8's baseline compiler is not the cause: without it (`--no-liftoff`), the same.
- **The PlayStation** stays the same compiled and interpreted in the BIOS's shell (60 s, through its menus: no game disc at hand), up to 2.5% faster than before (536 frames per second against 523).

## D109. CLUT loads wait for the batch they come in

Profiled in a browser (Chromium with WebGPU, VU1 in its worker, Jak and Daxter's title fly-over), the emulation worker spent about a third of its time in the GS renderer's CPU side (`texel-ps2-gpu`): setting primitives up, creating buffers, encoding dispatches, and wasm-bindgen's glue for those calls. The Node checks never saw it: they run with the GS drawing nothing.

- **The cause.** Jak draws about 58,000 primitives a frame, and loads a CLUT about 3,300 times. Each load was a dispatch of its own, and ended the batch of draws before it: 3,414 dispatches a frame, 17 primitives a batch.
- **CLUT loads wait for the batch's draw.** A load goes into a slot of its own (1,024 in turn), so the draws before it in the batch keep reading theirs: the loads are made just before the batch's draw, in one dispatch for all of them (an invocation per entry runs the loads in order, as entry `i` of a slot depends on entry `i` of the one before only). A batch still ends where it draws into a CLUT's memory (its whole pages) before the load, and at 256 loads. Now 309 dispatches a frame.
- **Fewer copies.** The primitives' words (about 15 MB a frame, 288 bytes each) go to the GPU as they are (`bytemuck`, which wgpu uses already), not through another vector of bytes; the GS's list of commands and the renderer's own lists keep their room from frame to frame (`Gs::commands` and `clear_commands` beside `take_commands`); the records VU1's worker sends back are copied once, not twice.
- **Result.** 12.5 frames per second before, 15.1 with the loads waiting, 16.5 with the copies gone: about a third faster in the browser (two rounds of 600 frames each, on a desktop with an RDNA 2 GPU). The GPU renderer and the software GS still agree on Jak (`compare`, 30 s: the same single frame differs as before), and the renderer's tests pass. `gpuStats` gives the batches and primitives drawn, and why batches ended.
- **Measured and left.** VU1's worker waits more than half the time: the emulation worker is the limit. Moving the GIF's and GS's register work into VU1's worker could gain at most 9.5% (measured by dropping it), but would send the draws back to the emulation worker, about 250 bytes each, several times what the pipe carries today. In the EE's compiled blocks, registers kept in locals made Jak 3 to 4% slower, and reading the page table's state once a block changed nothing: neither is kept.

## D110. A pair waiting for Q waits whole

A VU's upper and lower instructions issue together, so "both pipelines stall if hazards occur to either of them" (VU User's Manual, 3.4.2): with WAITQ in the lower slot, "the results of [the DIV] can be used from the Upper instruction" beside it (3.4.5, figure 3-9). The interpreter and the compiler ran the upper instruction first, then the lower one: an upper instruction beside WAITQ read the Q before the division landed. The same goes for one beside a DIV, SQRT or RSQRT waiting for the division under way.

- **Now** a pair whose lower instruction is WAITQ, DIV, SQRT or RSQRT lands Q before its upper instruction runs, the cycles it waited counted as a stall's (`Vu::stall_for_q`, and the compiler's). A test pairs ADDQ with WAITQ, and with a second DIV.
- **Spyro: A Hero's Tail.** Its renderer's polygon clipper (VU1 program 0x14) computes each edge's crossing with a plane as `ADDq` beside a `WAITQ` after the DIV: with the previous edge's Q, a triangle with a vertex behind the camera came out as a fan reaching further behind it, drawn as a green wedge over the main menu's right side, which is now gone.
- **Checked.** Compiled and interpreted VU programs stay the same on Jak and Daxter and on Spyro's menu (`check-ps2-vu.mjs`, 10 s each). Over the library (46 games, a minute each, against the same build without the change), 44 games give the same pictures every second; Kya: Dark Lineage and Midnight Club 3 show the same screens, their animations at other points from 45 s and 36 s (their own VU0 programs compute with the right Q now).
- **Not changed:** the flags. The MAC, status and clip flags reach the flag instructions four instructions after the one that set them, where the console counts four cycles (stalls included). Counting cycles changed nothing in the games tried, so the instruction count stays.

## D111. A depth buffer read as a texture reads as colour

Both GSes read a texture in a Z format (PSMZ32, Z24, Z16, Z16S) as CLUT indices: anything but CT32, CT24 and CT16 went through the CLUT. A depth buffer read as a texture reads as the colour format of its size, Z32 as CT32, Z24 as CT24, Z16 and Z16S as CT16 (with TEXA's alpha), in both GSes now; a test reads Z32 and Z16 texels so.

- **Kya: Dark Lineage** makes its fog's strength from its depth: it adds to the depth buffer's second byte (drawing into it as a Z32 frame), then draws the frame in PSMCT16 over itself, textured with the depth buffer read as PSMZ16, 8 pixels to the side, so that each pixel's depth lands in the upper half of its own frame word (its alpha), the other bits masked (FBMSK); a sprite then blends the fog in by that alpha. Read through the CLUT, the depth gave noise, and the fog drew contour lines over the whole scene, in its menu and in play: gone.
- **Checked** over the library (46 games, a minute each, against the same build without the change): only Kya changes, its title screen and its menus without the lines; the 45 others give the same pictures every second.
- **Not the cause, found on the way:** the GS's layouts (CT16 and Z16 over CT32 and Z32 memory) match the manual's tables, and the 16-bit draw writes the halves it should. Letting path 3 go at each VIF1 MSKPATH3 that lifts its mask (rather than when VIF1's DMA list ends) changed nothing visible in Kya: not done.

## D112. Path 3 let go by VIF1 moves a packet group at a time

A game masks path 3 with VIF1's MSKPATH3 around the draws that use a texture, and lets the next texture in between. On the console, path 3 runs beside VIF1 and VU1, and a masked path 3 stops at the end of its packet (EOP); VIF1 masks it again soon after. Here a VIF1 DMA list ran whole before path 3 was looked at again, and path 3's DMA ran whole once let go.

- **Kya: Dark Lineage** streams its textures that way: one GIF chain for the frame, a packet group per batch (a 64×64 texture, its mipmaps and its CLUT, uploaded as PSMCT32 to read as PSMT8, alternately at blocks 0 and 0x400), each VIF1 list masking path 3, drawing its batch, letting path 3 go. The whole chain went in at the first release: most batches drew with the textures and CLUTs of later ones, the scenery dark and blocky, its colours wrong.
- **Now** VIF1 stops after an MSKPATH3 that lifts the mask (`Vif::path3_released`, for the queue's VIF1 only: `VuSink::stops_for_path3`): path 3 goes there, after the work queued before it, then the rest of VIF1's words. Path 3 let go so moves a packet group (to EOP) at a time (`Bus::path3_paced`): one there, then one at each release or slice while unmasked, until its DMA ends (with its last packet; a chain no longer masked still ends). Path 3 started otherwise moves at once, as before.
- **Checked.** Kya's title screen and menus show its jungle as in PCSX2. Over the library (46 games, a minute each, against the same build without the change), three games change, all for the better: Kya; SSX on Tour (its language menu's highlighted word and its memory card dialog's text, which a strip of garbage crossed, are clean); Yetisports Arctic Adventures (its publisher's logo shown once, whole, and its title picture in one piece). The others give the same pictures every second. VU1 in a worker gives the same states as inline on Kya (10 s). Tests: a DMA of three EOP packets, let go by VIF1, moves one there and one per slice.

## D113. A stopped SPU2 transfer leaves its core idle

Stopping an SPU2 transfer (its channel's start bit cleared: the sound library's sceSdBlockTrans stop) dropped it without completing it (no interrupt, since Sitting Ducks), but left the core's STATX busy (0x400) for good.

- **Grand Theft Auto III** stops its title's auto-DMA, then its sound driver (SAMPMAN) resets both cores and waits for STATX's low bits to clear, twice: busy stayed, both waits ran out ("SPU:T/O [wait (reset)]"), and the game stalled on its loading screens.
- **Now** a stopped transfer clears the core's busy and ready bits (`Spu2::dma_stopped`); the stopped-transfer test checks STATX too. GTA III loads as in PCSX2, to its opening cutscene (by 50 s here, 60 s there: loading is faster here).
- **Checked** over the library (a minute each, against the same build without the change): only GTA III changes; the 41 others in both runs give the same pictures every second.

## D114. The SPU2's output areas and auto-DMA keep the console's time

Two things Grand Theft Auto: Vice City's sound driver (SAMPMAN2) measures before it says "PCM is go!": it plays a looping voice on core 1, watches the start of core 1's dry mix in sound memory (byte 0x3000) for its first word to change, once a lap of 512 samples, and each time looks where core 0's looping auto-DMA is (`sceSdBlockTransStatus`, MADR), then restarts that transfer from its second half. It wants four of five such positions between 0x200 and 0x700 into its buffer (a block into a half), and tries again otherwise. It tried for good: its RPC never answered, the game stayed on its first loading screen.

- **The output areas** were laid out wrong: each core wrote its final output and its voices 1 and 3 from 0x400 (core 0) and 0xC00 (core 1). The manual's table: core 0's voices 1 and 3 at 0x400 and 0x600, its voice mixes (dry left and right, wet left and right: MEMOUT) from 0x1000; core 1's input from core 0 (SIN) at 0x800 and 0xA00, its voices 1 and 3 at 0xC00 and 0xE00, its mixes from 0x1800. Written so now (`Spu2::write_outputs`); RenderWare's tick (IRQA at 0x400) still comes once a lap, core 0's voice 1 being written there each sample. A test reads a core 1 voice's dry mix at 0x1800 and 0x1A00.
- **Auto-DMA** moved a whole transfer (a half of the looping buffer, 2048 bytes) at its start, MADR left at its start, and completed once the core had played all but 256 samples: MADR read only 0 or 0x800 into the buffer. Now it moves a block (1024 bytes: 256 samples of each side) at a time, MADR past it, as the console does (`IopBus::adma_block`): the first at once when the core has nothing, then one each time the core's output position crosses 256 samples (the core asks then, and until it gets one: `adma_due`); the transfer completes with its last block. ADMAS turned off empties the core's input (its samples and its request): a transfer started again moves its first block at once. A test follows MADR through two halves and a restart.
- **Checked.** Vice City gets past its loading screens (the pictures PCSX2 shows, some 15 s later). Over the library (a minute each, against the build before D113 and D114): besides the two GTAs, three games change. Sitting Ducks loads for longer, to its menu at 45 s rather than 20 s (PCSX2 is still loading at 50 s). Grooverider shows the same menus, its animations at other points from 28 s. Midnight Club 3 differs by a few pixels in its last picture. The others give the same pictures every second.
- **Not changed:** BCR, which the console counts down as blocks move; no game read here looks at it.

## D115. The VIFs as the hardware tests have them

The ps2autotests suite runs small EE programs whose output a real console recorded (github.com/unknownbrackets/ps2autotests; run with `ELF=` in the boot example, `Ee::exec_elf`). Its VIF tests found these differences, all fixed in `vif.rs`:

- **UNPACK V2** writes x, y, x, y (it left z and w); **V3** writes the next element of its input as w, read and not used up, when it is in the word already read (it left w).
- **STCYCL's WL 0** is 256: a filling UNPACK of 256 vectors from one input (it was 1). The COL register a masked lane takes is the write cycle's (C3 from the fourth), as before.
- **STMOD 3** (undocumented) writes the data as it is and keeps it in the row, which a lane masked to the row then repeats.
- **A code's IRQ bit** stalls the VIF, but its channel goes on into the VIF's FIFO (8 quadwords on VIF0, 16 on VIF1: `Vif::fifo_words`) before it waits: a short transfer completes with the rest of its codes held (it stopped at once). **MARK's IRQ bit** interrupts without a stall, and MARK sets STAT's MRK.
- **The VIF's registers** read from the VIF (`Vif::read_reg`): STAT's VPS (1 waiting for a code's data, 2 stalled with codes held), NUM (the vectors an UNPACK still waits for), CYCLE, MODE, MASK, CODE, ITOPS, BASE, OFST, TOPS, the ROW and COL registers (most were what the EE last wrote, or nothing).
- **Checked.** dma/vif: basic, mskpath3, stcycl, stmod and intstall pass; unpack differs only in V3-32's w (left unwritten; see D134). Over the library (50 games, a minute each, against the same build without the change): only Midnight Club 3 changes, its menu's animation at other points from 36 s.

## D116. The FPU rounds and saturates as the console does

`fpu.rs` did f32 arithmetic on values clamped to IEEE's range: the largest exponent was ±0x7F7FFFFF, results rounded to nearest. The console (ps2autotests' cpu/ee_fpu) treats the largest exponent as an ordinary one, saturates at ±0x7FFFFFFF, and rounds toward zero; DIV, SQRT and RSQRT round to nearest.

- **Now** values go to f64 (which holds every PS2 float exactly, `fpu::to_f64`), and results come back cut to 23 bits of mantissa (`fpu::from_f64`; `fpu::nearest` first for DIV, SQRT, RSQRT, the latter dividing by the square root rounded so), beyond the largest exponent ±0x7FFFFFFF, below the smallest ±0. A MADD or MSUB whose product overflows gives that product's ±max (negated for MSUB), whatever ACC holds. MAX and MIN order -0 below +0; the C.cond compares order values (±0 equal, the largest exponent ordinary). CVT.S.W rounds toward zero.
- **FCR31** keeps its flags: O and SO on an add's or multiply's overflow (O and U cleared first), D and SD on a division by zero, I and SI on 0/0 and on a negative square root (I and D cleared first); U never (the console sets none in its underflow case). Its bits 0 and 24 read 1; CFC1 and CTC1 take FCR0 for registers below 16, FCR31 above.
- **The compiler** (`jit/compile.rs`) does the same in WebAssembly: f64 operands from the PS2's bits, results cut by bit operations, FCR31's O updated inline; DIV, SQRT and RSQRT go to the interpreter, as MAX and MIN did. Compiled and interpreted consoles stay the same (`check-ps2-compiler.mjs`, BIOS, Kya, Jak II); Kya runs as fast.
- **Checked.** cpu/ee_fpu: arithmetic, compare, convert, fcr, transfer pass (branch and branchdelay too, with D117). Left: MUL's and MADD's product is one unit low when the second operand's mantissa is all ones (1 × 0x3FFFFFFF is 0x3FFFFFFE, 0x3FFFFFFF × 1 is 0x3FFFFFFF: the multiplier's own way), and a few RSQRTs of the largest values.
- **Over the library** (50 games, a minute each, against the same build without the change): 30 games show the same screens, their animations at other points (rounding reaches their physics and animation); none breaks. Jak and Daxter's and Jak II's memory card notices now show all their text, as in PCSX2: a half-transparent box drawn behind the last line took its depth from the games' own float code (see the 2026-11-29 investigation), and hid the text where our rounding made that depth larger.

## D117. A branch in a branch's delay slot

The EE counted a branch's target and its link from `pc`, which, while an instruction runs, is the next one to run already: for a branch in a taken branch's delay slot, the first one's target. Now from the instruction's own address (`Ee::after`). The console then runs the first branch's target as the second's delay slot and goes to the second's target (cpu/ee branchdelay: BEQ, and BC1TL). BC1F and BC1T, not likely, take the next instruction in memory as their delay slot there instead (cpu/ee_fpu branchdelay).

- **Checked.** Both tests pass; compiled and interpreted consoles stay the same (BIOS, Kya, Jak II). Over the library (50 games, a minute each, with D118, against the same build without either): the same pictures every second.

## D118. Smaller differences the hardware tests found

- **MMI.** PEXT5 and PPAC5 (1-5-5-5 colours to bytes and back) and PMADDUW (unsigned, as PMADDW) were missing. PHMADH and PHMSBH write all of LO and HI: words 1 and 3 get the upper products (their complements for PHMSBH), as the console leaves them. cpu/ee_simd: all four tests pass.
- **VU0's control registers through CTC2 and CFC2.** The MAC flags are read-only; R takes 23 bits; 19 and 24 (reserved) read 0x2E30 and 0x0C0C; CMSAR1 reads back what was written (`Bus::cmsar1`). cpu/vu0_macro transfer passes.
- **The scratchpad channels.** SADR keeps a quadword's address in the 16 KiB (`& 0x3FF0`) and MADR no SPR bit, as written. dma/spr normal passes.
- **COP0's performance counters.** MFPS reads PCCR whatever its specifier; MTPS writes it only through specifier 0, its CTE, event and mode bits (0x800FFBFE). cpu/ee_cop0 performance passes.
- **The harness** prints the IOP's tty writes whole, as ps2link's tty takes them (the BIOS's takes less, and FILEIO then dropped the rest of a program's write): the EE kernel's thread and interrupt tests and the GS's signal and label tests, which seemed not to finish, pass.
- **Checked.** 50 of the suite's 55 EE tests pass. Left: the FPU's multiplier (a unit low with some operands) and a few RSQRTs, V3-32's w in UNPACK, and VU1's EFU functions and its "triace" test, whose arithmetic rounds toward zero on the console (the VUs here round to nearest).

## D119. The VUs round toward zero; the EFU follows the manual

The VUs' arithmetic was f32's, rounded to nearest. The console's rounds toward zero, like its FPU (D116; ps2autotests' vu tests).

- **Now** the upper instructions' adds, subtracts and multiplies (and MADD's and OPMSUB's products, rounded before the add) are done in f64, exact for one operation, their mantissa cut to the f32's, then converted (`vu::rz`, `add`, `sub`, `mul`): rounded toward zero, the range as before (beyond it ±infinity, which `res` clamps and flags as overflow). ITOF rounds toward zero too. The compiled code does the same with f64x2 lanes, two at a time (`Emitter::rz_binary`), and stays the same as the interpreter (`check-ps2-vu.mjs`, Kya and Jak II, 10 s each); the browser runs Jak's benchmark about 1% slower (14.7-14.9 fps against 14.8-15.0).
- **The EFU** (interpreted, compiled code calls it) computes as the console does where that could be fitted to the hardware test's results: values as the FPU takes them, ESUM, ESADD and ERSADD summed in order with each step rounded toward zero (exact), quotients and square roots rounded to nearest (most exact, a unit off for a few), and EATAN, EATANxy, EATANxz, ESIN and EEXP from the manual's series and constants (closer than the host's functions, a few units off: the unit's own precision). Overflow is ±0x7FFFFFFF.
- **Checked.** vu/games triace differs by one value in one unit (was two), vu/lower efu by 122 lines (was 236): the series and a few roots.
- **Over the library** (50 games, a minute each, against the same build without the change): 19 games show the same screens, their animations or geometry a little off from 3 s to 45 s on (the Jak games, Kya, the Raymans the most); none breaks.

## D120. VIF MARK reads back

The EE read the VIFs' MARK register as what it last wrote there; a MARK code's value went nowhere it could see. Now MARK reads the VIF's (`Vif::read_reg`), set by MARK codes and by the EE's writes (which clear STAT's MRK too).

- **True Crime: Streets of LA** chains its path 3 transfers from VIF1's interrupt and flips a frame when that interrupt reads MARK 0xFFFF: reading 0, it never flipped, and its renderer waited for good on its title screen, presses ignored. It reaches its main menu now, as in PCSX2 (at 40 s). A test reads a MARK code's value back.
- **Checked.** Over the library (50 games, a minute each, against the same build without the change): only True Crime changes.

## D121. Two themes, Texel and Graphite, and a light/dark toggle

A contributor redid the app's look ("graphite": raised panels, recessed fields and tab bar, buttons as keys, a monospace font, a new logo), for everyone, with a light variant nothing switched to. It comes in as a choice instead: the default look, now called Texel, stays as it was.

- **Two themes, two modes.** A theme is a look (Texel, Graphite); light or dark is a mode, which both themes have. The theme is the page's `data-theme`, the mode its `data-mode`, which sets `color-scheme`: without one, the system's (`style.css`). Each colour is given once for both modes, with CSS `light-dark()` (Vite turns it into variables older browsers follow). Graphite's page background puts its middle stop at 48% in both modes (42% dark and 55% light in the contributor's version: `light-dark` gives colours, not positions).
- **Each theme's files side by side** (`frontend/src/brand/<theme>/`: `theme.css`, `logo.svg`, `icon.svg`): Texel's palette and logo moved there from `style.css` and `index.html` (a diamond drawn in CSS, a favicon inlined), the same as before. Graphite's rules come after `style.css` and Texel's, and keep the specificity of the rules they override (their condition in `:where`), so the cascade is as it was in the contributor's version.
- **The theme is the account's** (`users.theme`, `PATCH /api/me`, the account page's Appearance section): it follows the user from browser to browser. OpenID Connect users can choose one too (their name and password stay the provider's). The page keeps the last theme in this browser too, to draw its first page in it before the account is known.
- **The mode is the browser's** (the header's toggle, between Play together and the avatar): light or dark often depends on the device or the hour. Choosing the system's mode goes back to following the system (when it changes, at sunset, say).
- **Served by Texel**: the font (Share Tech Mono, SIL Open Font License) is a pinned npm package bundled by Vite, not Google Fonts (the server's policy loads nothing from elsewhere), and only downloaded when Graphite uses it. Graphite's logo and icon are SVG, traced from the contributor's PNGs (6 KB and 2 KB, against 284 KB and 6 KB), without their soft shadow; the icon is the favicon in that theme. The Geologica font the contributor's page loaded was used nowhere: left out.

## D122. Administrators manage everyone's memory cards, and see what users do

Administrators could delete users, not look after their cards; nothing said what users did, nor which games they played.

- **Anyone's cards, the users' own page** (`#/cards/<console>/<user id>`): the card endpoints take `?user=<id>`, refused unless the user is that one or an administrator (`api::card_owner`). The page is the one users have (rename, delete, download, replace, copy, move or delete saves), titled with whose cards they are. The administration page's user list counts each user's cards and links there.
- **The activity log** (`activity.rs`, the `activity` table): sign-ins (with a password, the provider, or on registering), games started, rooms opened and joined (by users: guests without an account are only names), and changes to cards: created, renamed, deleted, replaced with a file, saves deleted, copied or moved; an administrator's change to someone else's card names its owner. Not recorded: what the emulator writes to cards as games save (a card write says when it is an upload, `?upload=1`), save states, browsing. Recording never fails what it records (a failed write is logged). Entries are kept a year (pruned each minute with expired sessions).
- **Games played**: the server only serves a game's files, a little at a time, so the page says when one starts (`POST /api/games/{id}/played`, from the player, never in the game's way); the title is the server's then, kept as it was. The administration page shows the log (everyone's or a user's, a hundred at a time) and the games each user played: how often, and when last.

## D123. The PS2's GS on the GPU in a worker of its own

The emulation worker is what limits the PS2 in browsers: VU1's worker (D57) waits about 40% of its time. A sixth of the emulation worker went to the GPU renderer's CPU side: setting each primitive up (edge functions, attribute planes), batching, and uploading to WebGPU.

- **The split.** With WebGPU and four cores or more, the canvas goes to a GS worker (`gs-worker.ts`), which owns the WebGPU device. The emulation worker's GS only records, as for the GPU before (D29); at the end of each frame `Ps2Emulator` encodes the recording (`Recording::encode`: the draws with their vertices, uploads, copies, CLUT loads, and the register sets the draws index) after the display's registers, and hands the bytes over (`setGsWorker`). There a `GsWorker` decodes them, sets the primitives up, draws, and presents. A save state asks the GS worker for GS memory and the CLUT, read after every frame sent before; a state loaded sends GS memory there, a reset clears it. Messages go in order and none is dropped.
- **The hand-off.** `postMessage`, transferring the buffer: no shared memory needed. Each frame is about 6 MB in Jak's jungle; a fresh buffer each frame (allocated and zeroed) cost 8% of the emulation worker, so buffers come back from the GS worker and are used again (`GsClient`). Draws are encoded from a buffer on the stack, appended once.
- **Pacing.** The emulation worker counts the frames the GS worker has not shown yet, and runs none while it is more than two ahead.
- **VU1's worker handed over once loaded.** In the app, the game never started: the emulation worker blocked on VU1's pipe (`Atomics.wait`) before the VU1 worker had loaded its module, and a nested worker's loading goes through its parent, so neither moved. The race was there before; the GS worker loading the same module at the same moment made it lose. The VU1 worker now says when it is loaded, and VU1 goes to it only then.
- **Without it.** On fewer cores, the GS draws in the emulation worker as before (`withGpu`). WebGPU failing in the GS worker leaves its canvas a plain one: the emulation worker then draws in software and sends its pictures there to paint.
- **Checked.** In the app on Jak: the title drawn, a state saved and loaded back. The encoding round-trips (a test); the compare example's `ENCODE=1` gives the same GPU frames, byte for byte, on Jak's boot to its title. The benchmark's `check=1` runs two emulators from the same state, one through the GS worker and one drawing in its own worker: their save states, GS memory included, are the same bytes after 120 frames, after loading one of them and running on, and after a reset.
- **Measured.** Jak's jungle in Chromium with WebGPU (the benchmark's `gsworker=1`, 1,200 frames): 18.45 frames per second drawing in the emulation worker, 20.53 with the GS worker (+11%); the GS worker is idle three quarters of its time. Left in the emulation worker: the EE's compiled code and its dispatch, about half; encoding about 3%.

## D124. aws-lc-rs as the TLS provider

rustls 0.23.48 deprecates its *ring* provider, which has no post-quantum key exchange. The server's outgoing TLS (OpenID Connect, avatars, the database) and netplay's QUIC (wtransport) now use aws-lc-rs, and so does the OpenID Connect tokens' signature check (`auth/jwt.rs`, the same API as ring's). The ban on aws-lc-rs, there to keep cmake and clang out of the build image, is lifted: aws-lc-sys builds with the image's C compiler alone. ring stays in the dependency tree: quinn-proto, under wtransport, depends on it whatever the provider.

## D125. Primitives that read what they draw sample a snapshot

The GPU renderer was not always deterministic: from Jak II's opening, run three at a time on one GPU, about one run in seven drew a few pixels of a frame otherwise (GS memory hashed each second: the compare example's `GPU_ONLY=1 HASH=1`). A primitive can sample, as its texture, memory it draws into itself (games blur or distort the frame they draw over). The GS draws a primitive's pixels one after the other; the GPU runs them in parallel, so a pixel read its neighbours' old or new values by chance. Batching already kept such reads and writes apart between primitives, never within one.

- **As PCSX2's hardware renderer.** It draws such a primitive from a copy of its render target taken before the draw, unless it samples outside the area it draws, or only the pixel it draws (a sprite copying the frame 1:1, unfiltered). The same rules here (`prims::feedback`): the texture's memory (whole pages along its buffer's width, all mipmap levels) against the memory the primitive writes; if it is the frame buffer's own layout, the texels sampled (from the vertices' coordinates, one more each way when filtered, the whole texture when coordinates wrap) against the pixels drawn; through another layout or the depth buffer, always.
- **The snapshot.** Such a primitive has PRIM's bit 31 set (PRIM uses bits 0 to 10); a batch holding one copies GS memory to a second buffer before its draw (a compute pass, 4 MB), and the primitive's texture reads come from there. Batching already splits off a primitive reading what one before it in the batch writes, so the copy is GS memory just before the primitive. Frame and depth reads stay on live memory.
- **Checked.** Thirty runs from Jak II, three at a time: the same GS memory every second (the hashes most runs gave before). Jak's boot to its title: the same GPU frames, and the same differences from the software GS every second; Jak II against the software GS: the same counts as before.

## D126. The scratchpad's outgoing channel in chain mode

Vice City froze in its first cutscene (Marco's Bistro) and its people were not at the table: the EE stopped on an address error about three seconds in. Every animated object replayed its first keyframes each frame: its root motion became a speed of about eight units a frame, a prop flew south of the map, and linking it into the world's sector grid (no clamp there) wrote over the time cycle's table before it.

- **The cause.** RenderWare's animation update stages its nodes in the scratchpad: channel 9 brings them in as a chain of REF tags with TTE (each tag ahead of its data), the game turns those tags into CNT ones there, and channel 8 takes them back in chain mode: a destination chain, its tags read from the scratchpad at SADR, each giving the memory address of the data after it. Channel 8 ran only in normal mode here, so the chain (QWC 0) moved nothing, and the nodes in memory never advanced.
- **The fix.** Channel 8 in chain mode reads its tags from the scratchpad (`Bus::spr_dest_tag`): CNTS and CNT go on, END (or any other ID) ends, as does a tag asking for an interrupt with TIE set; CHCR's upper half takes the tag's, as for the other chains. As PCSX2 does.
- **Checked.** A test of a destination chain. Vice City's cutscene plays its people around the table, 40 s without the error. Of the fifty games surveyed, GTA III, Vice City and San Andreas start such chains (thousands each); the others none.

## D127. VU0 programs that wait for the EE pause

VU0's microprograms run at once, to their end, when the EE starts them (VCALLMS); one that had not ended after 4,000,000 instructions was stopped as a runaway. Rayman 3 froze on its title, its EE spinning on CFC2 for vi06: its EE and a VU0 program pass a token back and forth through VI registers (the EE waits for vi06 to clear, then writes 2 to vi07 and vi06), so the program waits for the EE, and stopping it left the EE waiting forever.

- **Paused, not stopped.** A VU0 program not ended after `MAX_STEPS` instructions pauses where it is (`Vu::paused`: its count, its E bit). VPU_STAT shows VU0 running, BC2F and BC2T branch on it, and it goes on (`Vu::resume`): for 256 instructions (`VU0_SLICE`) each time the EE touches COP2 and after each slice of the machine's run, so an EE polling a VI register sees it move; to its end before a macro instruction, a move with its interlock bit, or the next VCALLMS, as on the console (one that still does not end is then stopped). VU1's runaways are stopped as before.
- **Save states.** The paused program is saved after the rest (format 5): states of format 4 and before load with VU0 idle, as they were saved.
- **Unchanged elsewhere.** Programs that end, all but Rayman 3's in the fifty games surveyed (the only one with a runaway), run as before; VPU_STAT and BC2F/BC2T read as before while VU0 is not running. ps2autotests: the same results before and after.
- **Checked.** Rayman 3 goes on from its title to its intro, the memory card notice and the name entry, as in PCSX2; VU0 has no runaway.

## D128. A microprogram's run sends the GIF 16 MB at most

A VU1 program looping on wrong data (Vice City Stories' renderer, ours wrong there: see the roadmap) ran its 4,000,000 instructions kicking the same packet: the GIF's output, recorded for VU1's queue (D57), asked for 11 GiB, and the process was killed (in browsers, the tab would be). Real VU1 memory holds 1,024 quadwords; no sane run sends a thousand times that. A run's XGKICKs past 2^20 quadwords (16 MB) now send nothing (`KICK_LIMIT`, counted from the program's start, interpreted or compiled: the compiler's XGKICK is the interpreter's). Runs that end within it are unchanged: none of the fifty surveyed games but Vice City Stories comes near.

## D129. A conditional branch right after its register is set reads the old value

Vice City Stories' and Liberty City Stories' 3D drew long spikes and flat polygons, and VU1 ran away thousands of times a minute: their renderer (program 0x6) ends its vertex loop with `LQI vf1, (vi2++)` followed at once by `IBNE vi1, vi2`. VU1 memory was right (the vertex count at TOP, the vertices after it); the loop was not. The VU's pipeline does not have the integer result yet when the next instruction's branch reads its registers: the manual (3.4.8) asks for "a one-instruction slot ... between a branch condition setting instruction and a condition branching instruction", flag checks (FCAND... FSOR) excepted. The game counts on the old value: its loop, entered with vi2 one past what vi1 compares with, ends when the old vi2 meets vi1. Read here as the new value, the loop missed its end and went on through memory (garbage vertices) or forever (a runaway, when the count was 7).

- **The rule.** A conditional branch (IBEQ, IBNE, IBLTZ, IBGTZ, IBLEZ, IBGEZ) right after an instruction that wrote one of its VI registers reads that register's value before the write; after a flag check or an integer load (ILW, ILWR), the new one (`branch_sees_result`). A load's VI result comes four cycles later, so the branch stalls for it and then reads it: MX vs. ATV Untamed tests a count with `ILW.w vi1` followed at once by `IBGTZ vi1`, and with the old value VU1 ran away 18 times in 8 s of its race's start (4 million instructions each) and the game stalled on its loading screen. As PCSX2 does (a branch that stalls keeps no old value; ILW and ILWR write VI with a latency of four). The interpreter remembers the register the last instruction wrote and its old value (`Vu::vi_before`); the compiler computes the branch's condition before the instruction ahead of it, when both are in the same block. A branch starting a block (the target of another) reads the registers as they are, in compiled code; the interpreter goes by the instruction run before it. Jumps (JR, JALR) are unchanged.
- **Checked.** A test of the four cases (right after, one between, after a flag check, after ILW). Vice City Stories from the survey's state: no runaways (VU1's instructions halved), its streets drawn as in PCSX2. Its compiled and interpreted VU1 agree second by second (check-ps2-vu.mjs, 8 s). ps2autotests: the same results. Survey run43 (no card) against run39: no regressions; Vice City reaches its map and play, Rayman 3 passes its title. Survey run44 (with a card) against run41: Vice City Stories no longer aborts (an 11 GB allocation at 190 s) and plays as in PCSX2 to 180 s, Liberty City Stories as well; MX vs. ATV Untamed stalled (above), which the ILW case fixes: the three games again with a card (run46), no runaways, the Stories as before, MX vs. ATV racing and pausing as in PCSX2 to 180 s.

## D130. SIF0 makes up a short block's last quadword from the one before

True Crime: Streets of LA printed "STREAM: Couldn't start streaming transport thread." on the IOP and its streamed menu video came late. Its EE library keeps its "bound" and "initialized" words at 0x482288 and 0x48228C, right after its one-word RPC reply buffer (0x482280). The EE takes SIF0 data in whole quadwords, so each reply also wrote those two words. We filled the quadword with the IOP memory after the reply (zeros), so "initialized" read 0 after the first stream command: the game started the stream thread again, and the IOP module refused, as it already had one.

- **The rule.** A block whose word count is not a multiple of four is made up, after its data, by the words in the same places of the last whole quadword that went into the FIFO. After a one-word block, that is the EE tag's address and the next IOP tag (whose second word, a count, kept True Crime's flag set). PCSX2 records it as a PS2 test result (Sif.h, "Junk data writing"). The IOP's DMA state keeps that quadword (`Dma::sif0_last`, with the one being filled and the padding left), saved after the rest (state format 6): states of format 5 and before load with no padding under way. The word count is masked to its 20 bits, as PCSX2 does.
- **Checked.** The SIF0 test now checks the padding, and a state test checks format 6 and the fallback from format 5. True Crime: no IOP error, the flag reads 0x10, and its frames match PCSX2's at 30, 40, 50 and 60 s, and from 60 to 180 s in the survey (run45). Survey run45 (no card, D129 with D130) against run43 (D129): True Crime is the only game whose pictures changed.

## D131. An EE timer wrapping to zero reaches a compare value of zero

MTV Pimp My Ride: Street Racing, with no memory card, stayed on "Checking Memory Card" for good after a few rounds of its no-card question (PCSX2 goes back to the question each time). The check runs in a job thread that sleeps between polls through the BIOS's alarms (SetAlarm, then SleepThread; the alarm's handler wakes it). The BIOS keeps its alarms on timer 3, counting horizontal blanks: when the next alarm lies past the counter's wrap, it sets the compare value to 0 to be told of the wrap. Our timers matched the compare value before handling the overflow, so a count wrapping to 0 never matched 0: no interrupt, the BIOS's notion of time stopped at the wrap, and any alarm due after it never came. The job thread slept forever, the menu waited for it.

- **The rule.** A count that overflows is set to 0 first, then compared: a compare value of 0 is reached on the wrap (with its interrupt, if enabled), and the overflow's interrupt is raised as before. As PCSX2 does (it tests the target after the overflow, `count >= target`). A compare value written at or behind the count still waits for the wrap, as before.
- **Checked.** A test of the wrap reaching a compare value of 0 on timer 3. Pimp My Ride from a state at 80 s of the survey's presses: before, the check from 82 s never ended; now the check and the question alternate to 130 s, as in PCSX2. ps2autotests: the same results. Survey run47 (50 games, no card) against run45: only five games changed; Pimp My Ride matches PCSX2 at every sheet time to 180 s, GTA San Andreas, Jak X, Jak and Daxter and Rayman Raving Rabbids only shift in timing and still track PCSX2. Survey run48 (29 games, with a card) against run44 and run46: the changed games (Vice City Stories, Jak II, Jak 3, The Lost Frontier, Pimp My Ride, PES 2009, Raving Rabbids) still play and track PCSX2 or only shift in timing; Jak II's and Jak 3's intro cutscenes look closer to PCSX2 than before.

## D132. The drive reads at the speed each read asks for

Games reached their menus and cutscenes 10 to 20 seconds before PCSX2 (Spyro: Enter the Dragonfly's memory card dialog at 40 s against 60 s, Killzone about 10 s early), so the survey's pictures, taken at fixed times, compared different moments. The drive read every sector at its top speed, the outer edge of a 4x DVD or 24x CD, and halved PCSX2's seek times. But a read's tenth parameter byte sets the spindle: bit 7 for a constant angular velocity (CAV), otherwise a constant linear one (CLV), and bits 0-2 the speed (0: the fastest). Most games' reads ask for 2x CLV (0x02), the rest for 4x CAV (0x83): read as PCSX2 reads them, about 1,080 sectors a second for the first and 1,080 to 2,700 for the second, against our 2,680 everywhere.

- **The rule.** As PCSX2 models the drive: 675 sectors a second at 1x on a DVD, 75 on a CD; in CAV, 40% of the speed at the centre to all of it at the edge, in proportion to the sector's place (a DVD's 2,298,496 sectors from the start of its layer, a CD's 360,000); in CLV, the speed asked for, at most 1.6x on a DVD and 10.3x on a CD. Seeks take PCSX2's 30 ms (fast) and 100 ms (full): halved before, because at full figures Jak and Daxter's sound driver lost a race against the EE's first request, which no longer happens with the reads' speeds. The speed comes from the command's parameters, which states already hold: no new state format. Not modelled then: the rotational latency and read-ahead buffering PCSX2 adds, and the time the spindle takes to change speed (since D136, they are). The speed is now the last read's (D136).
- **Checked.** A test of the speeds (CLV, the 10.3x limit, CAV at the centre and the edge). ps2autotests: the same results. Surveys scored by the mean distance of each game's pictures, every 10 s, to PCSX2's (64x48 grey thumbnails, summed over the games): no card, 745 (run47) -> 621 with the speeds (run49) -> 608 with the seeks too (run51); with a card, 747 (run48) -> 614 (run50) -> 573 (run52). The median time offset of each game's pictures to PCSX2's (for each of PCSX2's pictures, our nearest picture in time among the best matches within 30 s): the games ahead before, Killzone (-5 s), NBA Street (-11 s) and Rayman Revolution (-11 s), are now within 2 s, like the rest. Every game still exits normally; the games further from PCSX2 (Driver: Parallel Lines, the GTA games, Jak X, Spyro: A Hero's Tail, Tekken 4, TOCA Race Driver 3) were checked on the pictures: their menus and cutscenes are at another moment, nothing broke.

## D133. FSAND gives the status flag's bits under its mask

Midnight Club 3: DUB Edition Remix's garage drew its car as a pattern of black and white triangles, and the floor's reflections the same (PCSX2's software renderer draws a white car in a lit garage). The garage's VU1 renderer sorts each triangle of a strip into a pass by the side it faces: a 2D cross product of the screen positions, its sign read with `FSAND vi, 0x2` (the status flag's S bit), and that value ORed into the vertex's word as a bit. Our FSAND gave 1 or 0, as FSEQ does: the bit landed in the wrong place, and half the triangles went to the black pass.

- **The rule.** FSAND sets its VI register to the status flag's 12 bits ANDed with the immediate, as the VU manual and PCSX2 (`_vuFSAND`) have it; FSEQ still gives 1 or 0 (and FCAND, on the clip flag, gives 1 or 0 in VI01). In the interpreter and in the compiled code alike.
- **Found with** a state in the garage, a probe of the pixels (the frame buffer and Z before each triangle over them: the black ones came from another pass than the white ones), a dump of the frame buffer's alpha, and a disassembly of the VU1 program (its backface loop: `sub.x vf0`, then `fsand` four instructions later).
- **Checked.** A test of FSAND's bits against FSEQ's 1. The garage from the state: the white car with its reflections, the floor and the walls as in PCSX2. ps2autotests: the same results (none tests FSAND). Compiled VU1 against interpreted, in WebAssembly (check-ps2-vu.mjs, 10 s from the garage): the same state every second. Survey run53 (no card) against run51: only two games change, every other exits the same and gives the same pictures. Midnight Club 3's car is white from the garage on (36 s), and True Crime goes through the same menus at the same times, its animated backgrounds differing from 37 s. Run54 (card) against run52: the same pictures every second, game by game.

## D134. V3's w: the next element within the quadword

ps2autotests' dma/vif/unpack wants an UNPACK V3-32 to write its w: the next word of its input, 0 there. Ours wrote w only when the next element was in the 32-bit word already read, so never for V3-32 (D115).

- **The rule.** For V3-8, V3-16 and V3-32 alike, w is the next element of the input when it is in the same quadword, and 0 when the vector ends its quadword. This is PCSX2's rule for V3-16, which it notes it tested on the console. PCSX2's recompiler approximates it for V3-8 and V3-32, and its interpreter always takes the next element, as V4 does: games such as Ape Escape 3 rely on w being written.
- **Where the VIF is in its quadword.** `Vif::qpos` counts the words it takes. A DMA tag's VIF words are the second half of its quadword: `qpos` becomes 2 before them, unless a stall holds words back. On VIF1 the engine's VIF1 hears the same through a VU1 queue operation (`QPOS`). It is saved apart: state format 7, and older states load with 0.
- **Waiting for w.** The bulk path reads the next word in its slice; word by word, a vector whose w is in the next word now waits for it. If that vector is the UNPACK's last one taking input, the word that completes it is the next code, which then runs. The exception is an UNPACK with its IRQ bit, which must stall before the next code: there w comes only from the word already read, on both paths. 20,000 random streams give the same memory and state both ways.
- **Checked.** A test of V3-32's w within and at the end of a quadword. ps2autotests: dma/vif/unpack passes (51 of 55). Midnight Club 3's garage from a format 6 state is the same; with VU1 in its thread, it gives the same frame and state. Survey run55 (no card) against run53: all 50 games exit normally, with the same pictures every second (none of them is known to rely on V3's w). Run56 (card) against run54: the same, all 29.

## D135. VU flags are visible four cycles after, stalls counted

A VU microprogram's flag instructions (FSAND, FMAND, FCAND...) see the MAC, status and clip flags as they stood four instructions before: an instruction's flags were visible four instructions later, whatever the stalls between. PCSX2's microVU counts cycles: an instruction's flags are visible from four cycles after it issues, and `cycles` includes the stalls (`mVUsetFlags`, `findFlagInst`). After a stall, flags show up sooner than four instructions.

- **The rule.** Each flag slot also records the cycle its flags are visible from (`Vu::flag_ready`: the instruction's cycle plus four, stalls on VF registers and Q included). A flag instruction sees the latest of the last three instructions' flags that is ready by now, else those of four instructions before, which always are (`Vu::visible_flags`). Without stalls this gives the old rule. The compiled code picks the slot the same way (three `select`s), and records the ready cycle with the flags. Like `cycle` and the VF ready times, `flag_ready` is not saved: it starts over with each program.
- **Checked.** A test: a flag set, a three-cycle stall, a flag check two instructions later sees it, and without the stall it does not. ps2autotests: the same results. Compiled VU1 against interpreted, in WebAssembly (check-ps2-vu.mjs, 10 s): the same state every second, in Midnight Club 3's garage and in Jak II. Survey run57 (no card) against run55: all 50 games exit normally, with the same pictures every second Run58 (card) against run56: 28 games give the same pictures. Rayman Raving Rabbids differs in 11 seconds, all in its crowd cutscene (from 106 s): there dark slabs and bars cut across the rabbids, and with this rule they are gone. (PCSX2's references are elsewhere in the game at that time.)

## D136. The drive reads ahead, and waits for the disc to turn

The drive read each sector at the speed the read asks for (D132) and seeked by distance, but nothing else: a read always started from nothing, and a read close by cost only the sectors in between. Games still reached their menus earlier than in PCSX2 (Jak and Daxter its memory card dialog about 10 s early). PCSX2 models two more things (`cdvdStartSeek`, `cdvdReadInterrupt`, `cdvdSectorReady`): the drive goes on reading after a read until a buffer of 16 sectors is full, and a read that is neither a seek nor in that buffer waits half a rotation of the disc first.

- **The model** (`Cdvd::start_seek`, `advance`), as PCSX2's. After a read, and after a seek, pause or standby, the drive buffers the following sectors one at a time at the read speed, up to 16 (`ahead`, `ahead_in`). A read further than 8 sectors on a CD, or 16 on a DVD, seeks (30 or 100 ms, D132), and the buffer starts over there. A read closer than what is buffered takes from the buffer, as fast as DMA takes the blocks, in either direction, as PCSX2 compares only the distance. Other close reads wait half a rotation (the rotation time at that radius: at a constant angular velocity, the speed's; at a constant linear velocity, 1.4 times faster at the centre than at the edge, at 497 rpm for a CD and 1515 for a DVD at 1x), then a sector. A change from CAV to CLV takes the time the spindle needs to change speed (about 333 ms for a full spin-up), and empties the buffer. The spindle setting is the last read's (`spindle`).
- **State.** Format 8 appends the spindle setting, the buffer and the rotation time. An older state's read under way gets its next sector when it was due.
- **Found on the way: D137.** The first survey with this change (run59) left GTA: Vice City on its loading screen for good. The drive was not at fault: the new timing made the sound driver's SPU2 calibration fail every time.
- **Checked.** A test: a read on from a full buffer completes at DMA's pace, a far read takes a seek, a close one behind takes half a rotation and a sector. Survey run61 (no card, with D137) against run57: all 50 games exit normally; the distance to PCSX2's pictures goes from 589 to 536. Vice City, San Andreas, GTA III, Killzone (both), Kya, Midnight Club 3 and TOCA Race Driver 2 come closer; Jak X moves further (its gameplay at another moment). Run62 (card) against run58: all 29 exit normally, 573 to 564; MX vs. ATV Untamed, Sitting Ducks and Tekken 5 move further, by menus, play and opponents at other moments, not by anything drawn wrong.

## D137. A read from sound memory moves its data when it ends

An SPU2 DMA read (sound memory to IOP memory, channels 4 and 7) copied its data when it started, and finished 48 cycles a word later. PCSX2 takes the transfer address when it starts and copies the data when it finishes (`DoDMAread`, `FinishDMAread`): for 64 bytes, a sample later.

- **Why it matters.** GTA: Vice City's sound driver (SAMPMAN2) calibrates against the SPU2 at start-up and does not go on until it succeeds. It plays noise on core 1, reads the first 64 bytes of core 1's dry left output (sound memory 0x1800) over and over until their first word changes, and each time restarts core 0's auto-DMA and notes where its MADR is. All four of its readings must lie between 0x200 and 0x700 bytes, else it starts over. That first word holds samples 0 and 1. A read copied at its start can see sample 0 written and not yet sample 1, so the driver sees the change twice, a sample apart, and its second reading is a block on (0xC00). With D136's timing that happened in every try, and the driver tried forever. Copying at the end, as PCSX2 does, the read sees both samples.
- **Tried and dropped.** Two closer copies of PCSX2's auto-DMA: a restart that moves no block until the core asks (no request left from before the stop), and MADR going on 0x180 bytes a sample after each block, the transfer ending (its interrupt) once it has gone all the way. Each made Vice City's readings 0 or 0x400 apart from what it accepts, every time. The game passes its own restart address (the second half of its buffer) and expects the restart to take a block at once, as the auto-DMA here does (a restart with nothing queued takes one).
- **State.** A read under way is not saved (`Dma::spu2_reads`): after loading, it moves nothing.
- **Checked.** Vice City's calibration gets readings 0x400 (four of four), the game loads and plays its first cutscene. Surveys: see D136.

## D138. VU programs work out their pipeline's timing when compiled

The compiled VU programs did at run time what the interpreter does: every instruction pair compared the VF registers it reads with their ready cycles in memory, ticked Q's pending result, stored the cycle count, and computed and stored MAC, status and the flag history. Within a block, almost all of this is known when compiling. PCSX2's microVU works out stalls, Q's latency and which flags are needed when it compiles (`mVUanalyze*`, `mVUsetFlags`).

- **The cycle.** A block counts its cycles from a local base (`Pipe`). The VF results it writes are ready at known cycles, so their stalls are constants. Registers written before the block are ready by its third cycle at the latest: only a read in its first three cycles checks memory (`Vu::vf_ready`, `vf_mask`), and that stall restarts the count from where it issues (`rebase`). Q's pending result is a landing cycle: known after a DIV, SQRT or RSQRT in the block, else in locals. It lands when Q is read, as the interpreter would have landed it by then. At the block's end, the known ready cycles go to memory, and at the program's end or a stop, so do the cycle count and Q (`pipeline_out`). Helpers (the EFU, MFP, XGKICK) get the cycle count in memory before they run.
- **The flags.** The history of flags (D135) is stored only for instructions that a flag instruction within the next four may read, and for the block's last four. MAC and status stay in two locals (the last instruction's flags, and the OR of all of them since, for status's sticky bits), and go to memory before a history store, FSSET, a helper and at the block's end. Both are exact: no flag value changes, only when it is stored. Instructions are counted once per block, not once per pair.
- **Macro mode** (the EE's COP2 instructions on VU0) is unchanged: one instruction at a time, with memory as before.
- **The fuzzer.** `vu_jit::fuzz` makes random programs and states: every lower instruction except XGKICK, JR and JALR, forward branches and counted loops, I bits, Q pending, registers not ready yet, the cycle near its wrap. Each program runs interpreted, then compiled. The two must leave the same state: registers, flags and their history, Q, P, the cycle count, the ready cycles, memory. `check-ps2-vu-fuzz.mjs` runs it in WebAssembly, and shrinks a failing program to its fewest instructions (`min`). It found two older bugs in the compiled code, fixed here. A conditional branch first in its block, after a VI register written in the previous block's last instruction, did not see the register's old value. A program stopped for the interpreter left that old value behind. `Vu::vi_before` now holds the register and its old value, and the compiled code passes both on when it stops.
- **Checked.** The fuzzer: 20,000 programs, the same state every time. It sees a deliberate error: assuming registers from before the block ready a cycle sooner makes 187 of 3,000 programs differ. The unit tests pass. Compiled VU1 against interpreted (check-ps2-vu.mjs, 10 s) in Jak II, Jak X and Kya: the same state every second. Jak II in Chromium, with VU1 and the GS in their workers (the D137 base: 14.9 fps): 16.4 fps with the static timing, 16.6 with the history stored only where it is read. The locals for MAC and status gain 1 to 3% more for now: the emulation worker, not VU1's, limits the speed (see D139).

## D139. With the GS in its worker, the GIF goes there too

With the GS in a worker of its own, the emulation worker still ran the GIF and the GS's register work (vertices, primitives, transfers), recorded the drawing, then encoded and sent it to the GS worker each frame. With VU1 in its worker, this took a quarter of the emulation worker's time. The emulation worker is now the one that limits the speed.

- **The split.** The emulation worker's GIF forwards what it receives (`Gif::set_forward`): the quadwords of each path, and the ends of XGKICKs, sent each frame (`GS_FRAME`). It still follows the packets' tags, for the paths' arbitration, and does the three registers the EE sees: SIGNAL, FINISH and LABEL (A+D in PACKED mode, the only way to reach them). The GS worker has a GIF and a GS of its own, which replay the stream (`vu1q::replay_forwarded`) and record the drawing for the GPU. The GS's privileged registers stay on the emulation worker, and go with each frame as before. Reading GS memory back to the EE (TRXDIR 1) is not implemented, so the emulation worker never needs the GS's memory.
- **States.** The GIF's and the GS's state live in the GS worker. `GS_RESTORE` sends them with GS memory and the CLUT. A save asks the GS worker for them, and puts them in the state in place of the emulation worker's (`Ps2::with_gs_state`), with the privileged registers and the interrupt from the emulation worker. The save format does not change. With VU1 in this worker (no VU1 worker), VU1's queue keeps a copy of the GIF to record XGKICKs. That copy must not forward, or what it kept would grow without end.
- **Checked.** The benchmark page's check: an emulator with the GS worker and one drawing in its own worker run the same 600 frames of Jak II, then a state is loaded in both, then they reset. Their save states are the same bytes each time (with VU1 in the emulation worker). Jak II in Chromium: 16.6 to 19.4 fps.
- **Found on the way.** With VU1 in its worker, the same check gave the same bytes after 600 frames, but not 60 frames after loading a state. This was already the case before D138 and D139, and was not a difference in what the machines did. The VU's `seen` (the flags the current instruction sees) is the interpreter's own: compiled code never sets it, yet states keep it. After a load, the VU1 worker still has its programs compiled, while VU1 in the emulation worker runs them interpreted until they are hot, so the two left different `seen` behind. It is now cleared when a program ends, whichever way it ran, and the check gives the same bytes after the load too. Found with two diagnostics: `Vu::shadow`, which runs each compiled run again interpreted on a copy and keeps the first runs that end apart (none did, in Jak II, here and in the VU1 worker), and a field-by-field comparison of the two states.

## D140. VU1's GIF data goes from its worker to the GS worker

With the GS in its worker (D139) and VU1 in its own, what VU1 sent the GIF still went through the emulation worker: VU1's worker returned it as records, which the emulation worker copied out of the pipe, copied again into its memory, followed packet by packet, and forwarded to the GS worker in each frame's message. That was about 12% of the emulation worker's time, which limits the speed: without the records (a measurement, not a working console), Jak II ran at 22.8 frames a second instead of 19.7.

- **The data goes directly.** VU1's worker sends each batch's GIF data (paths and XGKICK ends) to the GS worker through a pipe of its own (`Vu1Engine::set_split`, vu1-pipe.ts's `Vu1Data`), numbered from 1. It follows the packets itself, and returns only what the emulation worker needs: the GS's SIGNAL, FINISH and LABEL writes (`rec::REG`), and VU1's state when asked.
- **In the same order.** Where the emulation worker replays the records of a sync, its GIF stream gets a mark (`rec::VU1`): the data of VU1's batches up to this one goes here. The GS worker takes it from the pipe there, so paths 1, 2 and 3 reach its GIF in the same order as before. Records dropped (a state loaded while batches ran) have their batches' data dropped too: the mark says from which batch to take it.
- **No waiting on each other.** VU1's worker writes a batch's data before saying the batch is done, so the data is in the pipe before the emulation worker can mark it. The GS worker empties the pipe at each message it gets, so VU1's worker does not wait for room while the GS worker waits for a frame.
- **Only with both workers.** Without the GS worker, or with VU1 in the emulation worker, nothing changes.
- **Checked.** A test: the same VIF1 words, with the data split or forwarded, leave the emulation worker's GS and the GS worker's GIF and GS the same. The benchmark page's check (an emulator with both workers against one drawing in its own worker): the same save state after 1200 frames of Jak II, after a state loaded, and after a reset, VU1's programs compiled or interpreted. Jak II in Chromium: 19.7 to 20.8 frames a second (three runs each). VU1's worker now does more (38.5 to 41 ms a frame): both workers are close to their limit.
- **Tried, and left out.** Compiled EE blocks going on to the next block directly (a WebAssembly tail call, checking what the EE's loop would check): the time between blocks went from about 11% of the emulation worker's to 3%, but the blocks themselves took longer, and the frame rate did not change measurably.

## D141. VIF data in bulk

With VU1 in its own worker, the emulation worker's VIF1 still takes every word VU1 gets, to keep its registers and to know where each code ends; VU1's worker's VIF1 does the work. The emulation worker went through MPG's and DIRECT's data a word at a time (DIRECT's in a buffer, made into quadwords for a GIF that was not there), and counted UNPACK's vectors one by one: about 10% of its time. VU1's worker spent about a fifth of its own unpacking, a lane at a time.

- **In bulk.** MPG's and DIRECT's data go in one step, as many words as came (DIRECT's in whole quadwords); a VIF that does not want them (`VuSink::values`) only counts them. UNPACK's vectors, without filling, are counted in one step; written whole when nothing changes them (no mask, no row, not V3, whose w depends on what follows).
- **The undefined 4-bit formats** (vl 3, but V4-5) go word by word, counted or not: their elements are half bytes, which the vector sizes rounded down.
- **The EFU** cuts its intermediate results to the PS2's precision with a mask where the exponent is in range (`fpu::cut`), not through the PS2's format and back.
- **Checked.** The test feeding random VIF codes (now MPG and DIRECT too) word by word and in random chunks: the same VU memory, micro memory and VIF state, and a VIF only counting gets the same state. `cut` against the round trip, on random values and every exponent's edge. The benchmark's check: the same save states (Jak II, 1200 frames, a state loaded, a reset). Jak II in Chromium: 20.8 to 22.4 frames a second; VU1's worker 41 to 36.6 ms a frame.

## D142. The EE's compiled code, as it is

With VU1's and the GS's work in their workers (D139 to D141), the emulation worker limits the speed: in Jak II, a third of its time is the EE's compiled blocks (3.6 million instructions a frame, in 262,000 calls), a tenth the loop calling them. Four changes to the blocks were tried; none made it faster, each checked (compiled and interpreted EE the same, booting the BIOS and 20 seconds of Jak II):

- **The GPRs kept in locals** (each loaded once, written back at the ways out and before the interpreter): 22.6 to 22.3 frames a second. The write-backs at every way out (each instruction can be one, for the slices of time) and the locals cost more than the loads saved.
- **The page table's state worked out once a block** (not at each access): 22.6 to 22.1. Every block paid for it, accessing memory or not, and its locals: V8's baseline compiler clears each local at each call.
- **Path 3's DMA in bulk** (as VIF1's): 22.4 to 22.0. Its transfers are short.
- **Loops in the block** (a taken branch back to the block's start looping in the compiled code, not returning to the loop calling blocks; Jak II's byte copy runs 29,000 times a frame): 22.73 to 22.78 over six rounds, a tie. The calls cost less than their number suggests.

V8 itself is not the limit either: compiling blocks with its optimising compiler only (`--no-liftoff`) gives 16.7 frames a second, and tiering up sooner (`--wasm-tiering-budget=20000`) under 1% more. Chaining blocks (D140) did not help. What is left is the work itself: fewer instructions run (more waits found and skipped, as the EE's idle loop and the IOP's idle thread are), or the EE's work spread over workers.

## D143. The IOP in windows of time, and in a worker of its own (measured)

The IOP was about a tenth of the emulation worker's time in Jak II. To run it in a worker of its own, alongside the EE, the two sides must exchange less often than every slice, and the same way wherever the IOP runs.

- **Windows of 16 slices** (`sif::EPOCH`). In each window the IOP's side runs its slices, then the EE's (in a worker, both at once). The SIF's registers and FIFOs are exchanged between windows as messages (`sif::ToIop`, `sif::ToEe`): each side's register writes, merged in the order of their slices (the EE's first within a slice); FIFO room for a window, as if drained every slice. The IOP counts the frame's time with its own clock (`IopClock`). Controllers' input goes to the IOP's side with the message; the EE's rare reach into the IOP's RAM and the CDVD's registers waits for the window under way there (`IopLink::access`).
- **The same machine.** Run in one piece, through serialised messages (`Loopback`, the boot example's `SPLIT=1`), on a thread taking the IOP's side as bytes (`IopMachine::to_bytes`, `SPLIT=2`): the same state, byte for byte, after 10 seconds of Jak II. The 50 games' survey: the same milestones as before, the same number of pictures (Killzone's varies, as before); their pictures drift, as the IOP's timing moved.
- **sifman's SIF0 race.** `sceSifSetDma` takes channel 9 idle for its interrupt handled: it starts the next chain itself, and the finished chain's callbacks never run. A transfer ending between the caller's `CpuSuspendIntr` and that check is rare on the console; with the FIFO room counted per window, a long transfer ends at a slice's end, anywhere (Jak II: OVERLORD waiting for its reply's callback, the game stuck at its first screen). SIF0's end waits while the IOP holds its interrupts off, four slices at most (Yetisports Arctic Adventures waits for such an end with its interrupts off; state format 9).
- **Fixed on the way.** A save state loaded gave the IOP the PlayStation's PRId (the CPU's default; not saved): an IOP reset after the load would take it for a PlayStation. The IOP's count of slices, saved, only went on with the console output's hook on. The SIF channels' ends no longer wait for FIFO room once their last word is in.
- **The worker, measured.** The benchmark page's `iop=1`: the IOP's side in iop-worker.ts, through iop-pipe.ts's pipes, the disc read there. Jak II: 17.3 frames a second in one piece, 16.4 with the worker (17.4 against 17.4 with windows of 64 slices). The worker runs the IOP's epochs in 7.2 to 7.5 ms a frame (its compiled code; about 5.5 ms in one piece), and the emulation worker waits 5.7 ms a frame for its replies: where the EE's slices cost little (waiting for VU1, the GS, the vertical blank), the IOP's are the longer, and the windows' exchanges (720 a frame) cost the rest. Spinning between windows instead of sleeping changes nothing. Natively, the IOP's thread is busy under 2% of the run: no measurable gain either.
- **So the app keeps the IOP in the emulation worker.** The windows cost nothing measurable there (17.23 against 17.32). The worker stays a benchmark option; making it the app's would also need its sound, memory cards, save states and netplay through it.

## D144. Reads at the disc's end, as PCSX2

R-Type Final's attract movie, the last file on its disc, goes black after its intro (about 176 s with no presses): its player reads the stream on, 16 sectors at a time, past the disc's end, and goes back to re-read the last chunks forever. PCSX2 does the same (black screen at the same moment, "Read past end of disc" logged thousands of times), so the black screen stays.

- **The drive at the end, as PCSX2's.** A read starting past the disc's last sector is refused (error 0x30, after a rotation; PCSX2's `cdvdReadErrorHandler`); one running past it gives its sectors up to the end, then stops with error 0x32, the outermost track reached (`cdvdReadInterrupt`). Before, the sectors past the end came as zeros with error 0x01 and the read went on to its end.
- **Diagnostics.** The drive's state line shows the read-ahead (sectors buffered, cycles to the next).

## D145. The EE's waits, found and skipped

D142 ended on the EE running fewer instructions. Counted over the library, many games spend most of the EE's time waiting in loops of their own, which neither the kernel's idle loop nor the polls of INTC_STAT cover: reading Count until enough of it passed (Kya), adding the time passed to a clock while a flag stays (Killzone), polling a semaphore through the kernel (R-Type Final), reading a timer (DBZ Budokai, MX vs ATV), counting in an idle thread (Ico), counting down a timeout (Rayman Raving Rabbids). `ee/wait.rs` finds such loops as they run, with no list of games or addresses, and lets the time pass without running them.

- **What a wait is.** From one place in the loop, the machine after a few passes is the one the last two alone give, at their times: the passes before do not matter (one that changes nothing and does not read the time needs none). Passes are tried with the interpreter and undone. A pass that does more than compute, use memory, read a few hardware registers and call the kernel is not one.
- **Counted passes.** A loop may also move values on by the same amount each pass. These are followed through a pass: they may be moved, added, stored and compared, nothing else. Each comparison must come out the same at the first pass and the last one checked, both its sides having moved in a straight line, so it came out the same in between. The machine after any number of passes is then known.
- **Leaving it.** The hardware registers and memory the loop reads change only between slices, so they are compared there. When one changes, an interrupt line changes, the loop would be left, or the run ends, the machine is put where it would be: the last passes are run, up to the very cycle. Timers are computed for the time they are read at, past or to come.
- **The limit.** That a loop reading the time is not left is checked by passes at times further and further ahead (at most 65,536 cycles), not at every one: a loop left only during a short moment of Count would be missed. None was seen.
- **The same machine.** Skipped or not, the same save state, byte for byte: 54 states from across the library, 2 seconds each (the boot example's `WAITS=1`). Two bugs were found this way: a check that looked one pass too late, and a trial pass leaving the loop whose writes were not undone.
- **Only with the compiler.** The interpreter in browsers runs every pass, so `check-ps2-compiler.mjs` compares the two.

## D146. Path 3 does not wait for VU1

Games streaming textures through path 3 between VU1's batches (Kya, GTA San Andreas, Grooverider) made the emulation worker wait for VU1's worker at each texture, about a hundred times a field: the GIF data VU1 sends must reach the GS before the texture. With both workers (D140), only its place in the GIF's stream is needed.

- **Placed, not awaited.** At path 3's data, the batch queued for VU1 is sent and its mark (`rec::VU1`) put in the stream (`Vu1Queue::place`). Its other records are read at the next sync. Every batch has run by the vertical blank's sync, before the frame's message, so the GS worker still finds the data in its pipe.
- **Only when the EE cannot tell.** VU1's data may hold the GS's SIGNAL, FINISH or LABEL. Reading their registers syncs first; their interrupts would come late, so the emulation worker waits as before unless IMR masks them, or when path 3 writes one of the three itself. Of 54 states, Kya and the two Midnight Clubs leave them unmasked (Kya handles FINISH's interrupt, and gains nothing here).
- **Checked.** The benchmark page's check (both workers against an emulator drawing in its own worker), 300 frames, a state loaded, a reset: the same save states in GTA San Andreas, Grooverider, Nightfire, MX vs ATV and Kya. GTA San Andreas in Chromium: 16 to 21.5 frames a second.
- **Tried, and left out.** The EE's hot blocks compiled again into one module, in the order they run (Jak II has 80,000 blocks in over a thousand modules, and calling one takes 48 ns there against 6 in Nightfire): no difference.

## D147. The GPU's batches end on the pages really shared

A batch of primitives ends when the next one reads what the batch writes, or the reverse (the GPU runs pixels in no order). Memory was compared as ranges: what a primitive writes went from the frame or depth buffer's first word to the last row of pages it draws. Rayman Revolution keeps textures in the unused part of its depth buffer: nearly each of its primitives ended a batch, and drew from a snapshot of all GS memory, 3,500 times a frame.

- **Pages.** Each primitive has the set of GS memory pages (512, a bit each) its box covers in the frame and depth buffers; each texture those of its texels, over all its levels, within its region when CLAMP has one. Batches end, and snapshots are taken, where these sets meet. 8-bit and 4-bit textures in a word's top bits are counted at their real size (a 32-bit texture's), which the ranges took too small.
- **Texels sampled.** Where a whole texture is in the way, the pages the primitive samples, from its vertices' coordinates, are tried instead: Jak II's font is declared 256×1024 and reaches the frame buffer, its text uses the top of it.
- **Checked.** The GPU's GS memory has the same hash as before in 54 states from across the library, 2 seconds each, and differs from the software GS by the same number of words in 12 games. Rayman Revolution in Chromium: 3,500 to 46 batches a frame, 22.6 to 54.9 frames a second. GTA III: 139,725 to 8,677 batches in those 2 seconds; Midnight Club 3: 261,245 to 15,231.

## D148. Compiled EE blocks start where code does

Blocks checked before each instruction that it still fitted in the slice (512 instructions), and left there when not. The next slice then started in the middle of the block, at any instruction, and that place soon got a block of its own: the rest of one already compiled. Jak II had 79,000 blocks, GTA San Andreas 116,000 and still compiling; most of their code, cold in the caches each time, was copies of other blocks' ends. Calling a block took 48 ns in Jak II, against 6 in Nightfire.

- **A check a segment.** A block checks once for each straight piece of code, up to a branch and its delay slot, 8 instructions at most. The slice's last few instructions are the interpreter's (16 and 32 instructions: the same speed).
- **Blocks start after a jump,** after another block's end, or after an instruction only the interpreter runs; not where a slice ended. From there, the interpreter goes on to the next jump.
- **Code watched whole.** A block watched only the memory of its first instructions for changes; now all of it.
- **Checked.** Compiled against interpreted in WebAssembly: the same state each second in 12 games, 5 seconds each. Blocks: 7,800 in Jak II, 15,000 in San Andreas. In Chromium: Jak II 20.6 to 24.2 frames a second, Jak and Daxter 25 to 32, Nightfire 21.5 to 22.8, San Andreas 21.8 to 52.

## D149. Compiled memory accesses read one table

Each load or store compiled to a test for the fixed windows, another for the page table being current, the page table's entry and flags, a range test for RAM, for writes the bitmap of lines with compiled code, then a second way for the scratchpad: most of a block's machine code.

- **A table of places.** For each 4 KiB page of the address space, for reads and for writes: what to add to the address to get the byte's own in the emulator's memory, RAM or scratchpad; 0 leaves it to the interpreter. An access is the table's entry, a test, and the access.
- **Kept right** because a block never goes on past an instruction that changes the mapping (all of COP0's end it): the table is compared with the mapping before a block runs, and made again when it changed. A unit test compares every page of the address space with `translate`.
- **Pages with compiled code** are the interpreter's for writes, whole pages rather than 64-byte lines; a page whose code is all gone is written directly again.
- **Checked.** Compiled against interpreted in WebAssembly: the same state each second in 16 games, 5 seconds each. In Chromium, 2 to 9% faster in 8 games: San Andreas 52 to 57 frames a second, Jak and Daxter 32.5 to 35, Jak X 26.2 to 28.5, Nightfire 22.7 to 24.6.

## D150. VU programs keep flags and registers until needed

With the EE faster (D148, D149), Jak II was limited by VU1's worker, busy all the time, most of it in compiled programs. Each arithmetic instruction computed all of MAC's flags, and took its operands through the PS2's float rules again, though they came from instructions that had done it.

- **Flags.** An instruction keeps its raw result, and what status's sticky bits need of all of them: signs ORed, the largest magnitudes, lanes never zero ANDed, denormals ORed. MAC and status are worked out where something reads them, or at the program's end; they now cross blocks in locals. Lanes an instruction does not write count as 1.0: no flags.
- **The flag history** (D135) is stored at a block's end only if one of the next four instructions, in the blocks it goes to, may read it, or if the program may end by then. A program that runs too long goes to the interpreter four instructions earlier, which writes the history again.
- **Operands.** The lanes known to follow the float rules (results, VF0, what is moved from those) are used as they are. The rules themselves: 6 operations instead of 10, with integer minimum and comparison.
- **Registers** stay in locals within a block, and are still written to memory at once. Only the halves with lanes written are computed, lanes are merged with shuffles (blends) instead of masks, and the constants are in locals, set once: browsers build a vector constant at each use.
- **Checked.** The fuzzer: 120,000 programs, the same state every time. VU1 compiled against interpreted in 12 games, 5 seconds each: the same state every second. In Chromium: Jak II 24.5 to 28.5 frames a second, GTA III 39 to 44, Kya 17 to 18.7; the others, limited by the EE, the same or slightly faster.

## D151. Compiled EE blocks go on with the next one

Compiled blocks are short, 8 to 19 instructions on average, and after each the emulator looked up the next and called it: up to a quarter of the emulation worker's time in Nightfire.

- **Tail calls.** A block's way out looks up the next one in the dispatch cache itself, and goes on with it by a tail call (`return_call_indirect`) if it is there, for this mapping, and fits in what is left of the slice. 27 to 106 instructions run per call now. Browsers without tail calls (checked once, with a module of 26 bytes) return after each block as before.
- **What the loop in between checked** holds still: while the EE is looked at for a wait (D145), no block goes on (`Ee::chain`); an instruction left to the interpreter stops the block after a change of mapping, a poll, or a write to compiled code (which now takes effect at once, as interpreted); the idle loop's addresses leave the dispatch cache, as time passes there without running it.
- **The IPU's bits** are read 64 at a time: 128-bit shifts are slow in WebAssembly. 1.5 to 5% faster in games playing a movie.
- **Checked.** Compiled against interpreted in WebAssembly: the same state each second in 16 games, 5 seconds each. In Chromium: Nightfire 25.3 to 27.6 frames a second, Jak X and San Andreas 2 to 3% faster, the others within 1.5%. In Firefox: Nightfire 21 to 24, San Andreas 50.7 to 53.5, Jak II the same.
- **Tried, no gain:** ways into a block at each of its checks, so that a slice ending inside one goes on compiled. The interpreter's part fell from 6.9 to 4.8% of the instructions in Jak II, and the speed did not change.

## D152. Fewer waits for VU1, and its data moved in bulk

- **Signals expected, not feared.** With FINISH's interrupt unmasked, path 3's data waited for VU1 (D146) in case VU1's own data held a FINISH: 7,600 times a second in Kya, which sends one a field. The quadword writing SIGNAL, FINISH or LABEL comes through VIF1, where the emulation worker sees it (the register's number, then zeros): path 3 waits only when the data queued since the last sync has one. Should a signal ever come without (VU1 making it itself, or keeping it from before), it is late once, until the next sync, and path 3 waits each time from then on. In Kya and the two Midnight Clubs, all 350 signals in 2 seconds were announced so. Kya in Chromium: 20.4 to 24.6 frames a second.
- **VIF1's DMA** copies its quadwords from RAM at once, not one by one through the bus. The memory FIFO too, which Midnight Club 3 sends everything through: 17.8 million calls a second with four words each. Midnight Club 3: 17.2 to 21.2 frames a second, Midnight Club II 53 to 60, San Andreas 60 to 62.
- **VU1's data in the GS worker** is no longer moved to the buffer's start at each batch taken (VU1 may be megabytes ahead): Jak II 28.5 to 31 frames a second.
- **Checked.** The same states as before in all 54, 2 seconds each. Both workers against an emulator drawing in its own worker: the same save states in Jak II, Kya and Midnight Club 3, with a state loaded and a reset.

## D153. EE blocks smaller where they run

- **Measured.** The emulation worker spent 48% of its cycles in Jak II waiting for instructions (hardware counters): the blocks' machine code did not fit the processor's caches. A typical block had 900 bytes it ran and 1,900 for what almost never happens (the interpreter behind each load and store), mixed together.
- **Branch hints** (WebAssembly's `metadata.code.branch_hint` section, `Code::hint`) say which side is likely: browsers lay the other at the function's end. One without support ignores the section.
- **Registers in locals.** The memory is shared between workers, so that browsers keep every load of it, even of what was stored just before. A block now keeps the lower 64 bits of the registers it read or wrote in locals (`Gen::held`), and still writes memory at once: nothing is to be put back where a block stops. Alone this gained nothing (every block declared 32 locals, and the fallbacks were still in the way).
- **A branch's target** is worked out where the block leaves or the interpreter needs it, no longer at each branch (`Dest`).
- **Frames a second in Chromium:** Nightfire 27.7 to 30, San Andreas 60.5 to 64, Midnight Club 3 21.2 to 22.3; Jak II and Kya the same, VU1 being their limit. The same states compiled and interpreted in 18 games, 5 seconds each.
- **Tried, no gain:** V8 optimising blocks sooner, or all from the start (slower).

## D154. UNPACK in one loop for nearly every case

- VIF1's data went through one loop only as whole vectors, unmasked, with nothing added. Masks, the row added (STMOD 1), V3 formats and skipping writes (CL > WL) each went a vector at a time through the general path: 14% of VU1's worker in Jak II and Kya. All of these now go through `Vif::unpack_fast`, the mask worked out once for its four rows; filling (WL > CL) and the row accumulated stay in the general path.
- Kya 24.6 to 28 frames a second in Chromium, Jak II 31.4 to 32.5, Midnight Club 3 22.2 to 22.7. Checked against the word-by-word path (random formats, cycles, modes and masks, in chunks up to 90 words), and the same states in all 54, 2 seconds each.

## D155. The IOP's blocks without the PlayStation's timing

- **No cycles counted.** The IOP's time is its instructions' count (D103), but its CPU still counted the PlayStation's cycles: the instruction cache, memory's and the multiplier's waits, at each instruction, interpreted or compiled. Nothing read them. `CpuBus::TIMED` turns them off for the IOP; the PlayStation's CPU is as it was.
- **Checks by segment.** Its blocks checked the slice's end after each instruction, and now before each segment of 8 (as the EE's, D148), the instructions counted when compiling. A load or store tests for RAM with one mask; the scratchpad goes through the interpreter.
- **Blocks start where code does.** A slice ending amid a block had the next one start there, and a block compiled from there: 8,971 blocks in Jak II, now 2,058.
- **Frames a second in Chromium:** San Andreas 61 to 66, Jak X 32.3 to 34.6, Kya 27.6 to 29, Nightfire 29.8 to 31; Jak II and the Midnight Clubs within 2%. The same states compiled and interpreted in 18 games, 5 seconds each.
- **Blocks chained.** With WebAssembly's tail calls they go on in one another as the EE's do (D151), through a table of 4,096 slots (`Slot`: the block's address, and its pages' write counts when its code was checked), which `Jit::call` looks at before its map too. A small gain: Midnight Club II 64.2 to 66.2, Jak X 35.2 to 36, Midnight Club 3 22.9 to 23.2, the others the same. Checked as above.

## D156. The IPU's bits kept in hand

- The bit reader (`ipu::Bits`) took its 64-bit words from the input's queue at each read, two or three times a coefficient; it now keeps the last two. The colour conversion works out what a chroma sample adds once for its four pixels.
- Chromium: R-Type Final 29.2 to 30.6 frames a second, Jak X 35.4 to 37, Nightfire 29.8 to 31.3, Driver: Parallel Lines 38 to 39.9. The same states in all 54, 4 seconds each.
- Firefox, since D151: Jak II 22.9 to 24.2, Nightfire 24 to 26.

## D157. More of the EE compiled: products, unaligned doublewords, MFC0

- Compiled blocks called the interpreter for MULT and MULTU (both pipelines), MFHI1 to MTLO1, MFSA, MTSA, LDL, LDR, SDL and SDR: up to 2% of a game's instructions, each costing many times a compiled one, the registers kept in locals (D153) lost at each. All compiled now.
- **MFC0** ended its block, as every COP0 instruction. It changes nothing that stops one (interrupts are looked at between slices): blocks go on after it, and a register that time does not change (all but Random, Count, Cause, the debug and performance counters') is read in the block. 5.9% of Kya's instructions, about 1% of Nightfire's and Jak X's.
- Chromium: Nightfire 31.1 to 35.1 frames a second, Jak X 36.5 to 39.2, R-Type Final 29.7 to 31.2, Midnight Club 3 23.2 to 24; Jak II and Kya the same. The same states compiled and interpreted in 18 games, 5 seconds each.

## D158. Kya: signals told from values, and the GPU's primitives found by tile

- **Fewer false signals.** D152 took any 0x60 to 0x62 followed by zeros in VIF1's data for a write of SIGNAL, FINISH or LABEL. Most were a value, not a register: 0x60 to TEX1, in many textures' setup. The words two before and two after tell (`vu1q::signal_data`): there they are registers' numbers. Kya's emulation worker waited 23% of its time for VU1, now 0.2%. Firefox: 25.7 to 29.6 frames a second; Chromium: no faster, the GPU being its limit there.
- **Primitives by tile.** Each pixel of a batch's area went through all the batch's primitives (256), comparing its place with each one's box. Each group of 8×8 pixels now finds first which primitives meet it, a bit each, and its pixels go through those only, in the same order. Batches can then be larger, 1,024 primitives: 45% of Kya's ended for being full.
- Kya in Chromium: 28.5 to 39.3 frames a second (43,089 to 26,308 batches in 2 seconds), Jak II 32.7 to 33.9; the others the same, the GPU not being their limit. The GPU's GS memory has the same hash in all 54 states, 2 seconds each; both workers against one, the same save states in Kya.

## D159. The EE's memory table kept when ERL changes

- Midnight Club 3 sets and clears Status.ERL all the time, for a few instructions. ERL unmaps kuseg, so compiled code's table (`jit::direct`) was made again at each change: 10,780 times in the measure, 24,076 pages each, 6% of the emulation worker's time. The table is now the mapping without ERL, and the interpreter runs everything while ERL is set. 23.9 to 25.0 frames a second; the other games measured do not change.
- VIF1's data is searched for signals (D152) sixteen words at a time: Kya 2% faster.
- Tried, no gain: finding a VU program again without comparing its code, by the KiB of micro memory that changed.
- Tried, no gain: fetching the interpreter's instructions from RAM directly, its diagnostics behind one test.
- Left (until D166): a slice's last instructions (up to 8) and the next one's first, until a jump, are the interpreter's: about 13 in each slice of 512 in Midnight Club 3, some 30 in Jak II. The interpreter is about 8% of the emulation worker's time in Jak II. Blocks that can be entered at their later segments would run them, but could keep no register in a local from one segment to the next (D153).

## D160. VU programs optimised sooner in Firefox

- Firefox runs every WebAssembly function in its baseline compiler first. It optimises a function once a counter, set from the function's size, runs out (at most 127 less for each call or loop turn), and one function at a time in the whole process (SpiderMonkey's `WasmHeuristics.h`, `HelperThreadState.h`). In Jak II the VU1 worker was the limit there, 73% of it in VU programs, and the emulation worker waited for it a third of its time; not so in Chromium.
- A VU program called without a VU now only turns in its dispatch loop, and `install` calls it so once, for enough turns to use the counter up. Firefox: Jak II 23.6 to 25.8 frames a second, Midnight Club 3 20.7 to 21.5 (means of two runs each); Kya and Nightfire the same. Chromium: the same.
- What is left there: with Firefox's baseline compiler off (`javascript.options.wasm_baselinejit`), Jak II ran at 31.8, before this change. The EE's blocks (thousands, in one queue) and the core itself are the likely rest, not measured apart. Fewer, larger or better chosen functions to optimise would be the way.

## D161. VU programs in functions of about 400 instructions

- Replaces D160's call without a VU. A compiled VU program was one function, up to 890 KB in Jak II: Firefox optimises function by function, the larger the later, so a program ran for long in baseline code. Its blocks are now grouped by address, about 400 instructions to a function, a loop shorter than that kept whole where it can be; the exported function goes from one group's to another's. A group's function loads the program's state from memory and stores it back when it leaves.
- Firefox, the first half minute: Jak II 26.5 to about 28 frames a second; Midnight Club 3 and Kya the same. Once warm (900 frames before measuring), the same as before, 25.5: the gain is in warming up only. Chromium: the same.
- Smaller groups (64 or 160 instructions) took Jak II from 34.6 to 30-32 in Chromium: too many exits from one function to another.
- D160's guess about the rest was wrong. The EE's blocks do not wait in a queue: the threads that optimise are nearly idle. Calling EE blocks early in the same way gained nothing (Jak II 27.9 with, 27.3 to 28.0 without). And once warm, Firefox as it comes (25.8) is faster than with its baseline compiler off (23.2).

## D162. The GPU's uploads through mapped buffers, in Firefox

- Once warm, Jak II's limit in Firefox is the GS worker, busy 98% of the time, and `writeBuffer` was 18.6% of it. In Firefox a frame's primitives, data and jobs are now written to a buffer already mapped, which the GPU copies to theirs; it is mapped again when the GPU is done, and used for a later frame.
- Firefox (means of two runs): Jak II once warm 25.2 to 27.3 frames a second, Kya 29.8 to 34.3, Midnight Club 3 21.5 to 21.9, Nightfire the same.
- Not in Chromium: with it there, Kya went from 39.8 to 31.4. It keeps `writeBuffer`, at the same speed as before.
- What is left in that worker: setting the primitives up (16%), taking VU1's data out of its pipe (13%), then the GIF and the GS's registers.
- Tried without gain in Firefox, and left out: working out only the attribute planes the shader reads (setup 6 to 10% faster natively, the same pictures in 54 states, but no more frames); starting again at the beginning of the buffer that holds VU1's data once it is empty.

## D163. Uploads straight into the browser's mapping

- wgpu's view of a mapped buffer is a copy in the browser: the whole range is copied to WebAssembly's memory, then back once written. D162's writes now go straight into the browser's own mapping (`Buffer::as_webgpu`). Firefox (means of two runs each, alternated): Jak II once warm 27.5 to 27.9 frames a second, Kya 34.2 to 35.0, Midnight Club 3 21.75 to 22.0.
- Tried without gain, and left out: primitives as a head of 4 words and a body of only what each needs. Jak II draws about 43,000 primitives a frame (of 83,000 sent: the others cover no pixel), 8.3 MB at 48 words each, about 5.7 MB packed so. The pictures were the same in 54 states, and the frame rates too, in Firefox and in Chromium.
- So the amount uploaded is no longer what limits the GS worker: its time goes to setting primitives up (17%), taking VU1's data (13%), the GIF and the GS's registers (25%) and images (9%).

## D164. The snapshot of GS memory: only the pages read

- A primitive that reads, as its texture, memory it draws into reads a copy of GS memory taken before its batch. All 4 MB were copied each time: 28 times a frame for Jak II's Dolby logo, 170 times (713 MB) in play. Now only the pages such primitives can read are, runs of them up to 32 pages apart joined: a few pages more cost less than another dispatch (without joining, Jak II went from 170 dispatches to 616).
- A frame's copies: Jak II 713 to 33 MB, Kya 254 to 20, Midnight Club 3 66 to 16. GS memory the same in 54 states.
- Natively, a frame submitted and drawn: Jak II 16.4 to 15.2 ms, Kya 18.6 to 18.1, Midnight Club 3 5.3 to 5.2, on a fast graphics card. In the browsers, the frame rates are the same there: the GPU is not the limit. Slower GPUs may gain more; not measured.

## D165. The GS worker not split in two

- D162 and D163 took the GS worker for Jak II's limit in Firefox, busy 98% of the time. It is busy, but the others hardly wait for it. Measured with its work taken out (nothing set up or drawn, VU1's data not read), so the most any split could give: Jak II once warm 27.9 to 28.5 frames a second, Kya 35.2 to 37.4, Midnight Club 3 21.9 to 22.2. Not worth another thread.
- The limit is the emulation worker. In Jak II, 11% of its time goes to the interpreter at the ends of the EE's slices (D153's note).
- Corrected by D167: that holds for Firefox once warm. In Chromium, and in Firefox while it warms up, Jak II's limit is VU1's worker.

## D166. The EE's slices end where a jump lands

A slice ended after 512 instructions exactly, mostly in the middle of a compiled block: its last instructions, and the next slice's first until a jump, were the interpreter's. In Jak II that was about 30 of the 512, and 11% of the emulation worker's time.

- **The rule.** A slice ends where a jump lands, the first at its 512th instruction or after, and 80 later at most. What ran too many comes off the next slice, so that the EE keeps its time against the rest of the console. A block ends there too, and the next slice starts with one.
- **The same compiled or not.** The interpreter stops at the same places: where a slice ends depends on the game's code alone, as saved states and netplay need. The loops skipped as waits end theirs where running them would. A branch to the instruction right after its delay slot does not count as a jump, in either.
- **Saved states** keep what is owed to the next slice (format 10). Older ones load, with nothing owed.
- **Timing.** Interrupts may be seen up to 80 instructions later than before (D50: up to 512), which changes every game's timing a little.
- **Checked.** Compiled against interpreted in WebAssembly: the same state each second in 20 games, 3 or 4 seconds each. Waits skipped against run: the same state in all 54, 3 seconds each. Saved, loaded and run on: the same in Chromium and Firefox (3 games). The library, 53 games booted for a minute before and after: the same screens, moving pictures a frame or so apart in a few (Killzone ran out of the test's time in both, after about 25 seconds).
- **Frames a second,** before and after, in Chromium: Jak and Daxter 40.5 to 44.8, Grooverider 82.3 to 86.9, Midnight Club 3 25.2 to 26.3, Kya 39.2 to 40.2, Jak II 34.6 to 34.9. In Firefox: Jak and Daxter 36.7 to 39.3, Midnight Club 3 22.1 to 23.3, Kya 34.8 to 35.7, Jak II the same (28).

## D167. The vertical blank does not wait for VU1

At each vertical blank the emulation worker waited for VU1's worker to finish everything sent, so that the GS had the whole frame: 6 ms a field in Midnight Club 3, 6.5 in GTA III, 4 in Jak II. A slow frame of VU1's could not be made up for by a quick one.

- **The rule.** At the vertical blank, VU1's work is sent and its place in the GIF's stream kept, without waiting. VU1 may be 2 vertical blanks late at most, and everything is waited for every 32.
- **Signals.** What the EE can see of VU1's output is the GS's SIGNAL, FINISH and LABEL. Those in VIF1's DIRECT data (path 2) are now followed on the EE's side and applied at the same points as before, without waiting for VU1. Data unpacked to VU1's memory that may hold one (path 1) still waits. Whether it may is told from the register number's place in the quadword, with zero after it: looser rules gave false alarms in San Andreas, Grooverider and NBA Street.
- **The GS's registers.** The display's do not need VU1, as long as SIGNAL and FINISH are masked. Without that condition, Kya's state changed.
- **Checked.** The same state as before in all 54, 3 seconds each. No signal of VU1's came unforeseen in the 54, 8 seconds each. Saved, loaded and run on: the same in Chromium and Firefox (12 games).
- **Frames a second,** before and after, in Chromium: GTA III 58.9 to 84.4, Midnight Club II 66.6 to 80.1, Midnight Club 3 26.2 to 30.9, Nightfire 66.8 to 74.7, Rayman Revolution 100.8 to 115.1, Enthusia 123.5 to 138.7. In Firefox: GTA III 54.5 to 72.9, Midnight Club II 62.0 to 69.8, Midnight Club 3 24.1 to 27.9. Games that the emulation worker limits (Kya, Grooverider) are the same, and so is Jak II, where VU1 itself is too slow (D168).

## D168. The EFU's common functions compiled

- With D167's waits gone, Jak II's limit in Chromium was VU1's worker, busy 96% of the time. Its programs left about 150,000 instructions a field to the interpreter, nearly all MFP, ERLENG and ELENG (a vector's length, and one over it). Those three, ESADD and WAITP are now compiled. The rest of the EFU, XGKICK and the random numbers are still the interpreter's: the games measured use them little, XGKICK apart.
- The results are the interpreter's to the bit: f64s, each step cut as the PS2 does, P's latency included.
- The pipe to VU1's worker is 8 MB instead of 4: the emulation worker waited for room in it. 16 MB gave no more.
- **Checked.** 320,000 random programs the same compiled and interpreted, the fuzzer now making values whose squares are at the edges of the range (a limit put wrong on purpose was found in 18 of 60,000; 2 before). The same state each second in 8 games, 4 seconds each. Saved, loaded and run on: the same in Chromium and Firefox (6 games).
- **Jak II,** frames a second, in Chromium: 35.2 to 36.8 with the functions compiled, about 37 with the pipe too; VU1's time a frame 27.3 to 24.7 ms. In Firefox: about 31 before and after. Jak and Daxter and Grooverider: the same, VU1 is not their limit.

## D169. The EE's instructions still interpreted inside blocks

- Compiled blocks left up to 139,000 instructions a field to the interpreter in Jak II, 123,000 in Jak and Daxter, 46,000 in Kya. Counted by instruction, most were PMADDH, PMULTH and PMFHL (Jak's), the branches on the FPU's condition (over half of Kya's), DIV.S, MAX.S and MIN.S, and the unaligned words (LWL, LWR, SWL, SWR).
- **Now compiled:** those, with PMSUBH, SQRT.S, RSQRT.S, CFC1 and CTC1. A division by zero or the root of a negative number, which set flags, are still the interpreter's, as are PMFHL.SLW and VU0's lower instructions in macro mode. Blocks now go on past a branch on the FPU's condition.
- **Checked.** 160,000 random blocks of these instructions, on registers at the edges of their ranges, the same compiled and interpreted (a fuzzer made for this and not kept; it found a rounding put wrong on purpose in 2,755 blocks of 20,000). The same state each second in 12 games, 4 seconds each. Saved, loaded and run on: the same in Chromium and Firefox (6 games).
- **Frames a second,** before and after. Chromium (means of two runs): Jak and Daxter 45.3 to 48.7, Midnight Club 3 31.2 to 31.9; Kya and Jak II the same (VU1 is Jak II's limit there). Firefox (one run each): Jak II 31.4 to 33.4, Jak and Daxter 39.7 to 42.1, Kya 36.9 to 38.1, Midnight Club 3 27.6 to 28.5.

## D170. VU1's data copied once, pipes aligned, DMA in loops

D169 left Jak II at VU1's limit. Removing VU1's rounding, or its clamping, from the compiled programs (as a ceiling, not kept) gained 2 to 3% at most: VU1's busy time fell by 2 to 3 ms a frame, yet the frames hardly came sooner. Timed waits between the threads showed why: the GS worker spent 5.3 ms a frame taking VU1's data (8.8 MB a frame in Jak II), only 0.75 ms of it waiting. The rest was copying it.

- **Copied once.** `Vu1Data.take` gave VU1's batches joined in a new array, which `vu1` copied again into WebAssembly's memory. It now gives views of the pipe's buffer, which Rust copies once into the data it runs (the pipe keeps them while they are in use: `pin`).
- **Aligned.** V8 copies between memories quickly only when both ends are aligned alike. Batches in the pipes are now padded to 8 bytes, as are their heads, and so stay aligned. The emulation worker's sends to VU1 took half the time in Midnight Club 3 (1.1 to 0.5 ms a frame).
- **Read in place.** VU1's worker reads each batch straight into its WebAssembly memory (`room`, `processRoom`), not into a buffer copied from.
- **Less allocation.** The ops batch's buffer is reused after it is sent, not grown again from nothing each time (about 64 KiB). The IPU's stand-in while it runs (`Ipu::bare`) no longer allocates its matrices, many times a frame.
- **The GIF's follower** skips PACKED data with no A+D register whole, as it did IMAGE data, rather than a quadword at a time (`follow_bytes`). A test checks it against following quadword by quadword on random packets cut at random places (2,000 streams).
- **The GS's GIF** takes PACKED data in one loop for the rest of a packet (`write_bytes`), not through `write`'s checks each quadword: Kya 2% faster, Jak and Daxter 1% (the GS worker is about as busy as the emulation worker there). The same test checks it, sending to a GS. IMAGE data too: the whole quadwords that fit in the transfer are recorded in one go (`Gs::write_images`), the same commands and transfer left as by `write_image` for each (a test of 1,000 random uploads of every pixel size, cut anywhere, some longer than their transfer). Kya 2.3% faster.
- **DMA in loops of their own.** Path 3's channel from memory and the scratchpad's two channels went through `run_dma`'s loop a quadword at a time, with its checks and the bus's general reads and writes for each: about 110,000 quadwords a field in Kya (path 3), 100,000 in Jak and Daxter and 30,000 in Midnight Club 3 (the scratchpad's, into the memory FIFO's ring there). `gif_run` and `spr_run` take them in a loop each, MADR, QWC and SADR as the quadwords one by one leave them (interleave mode and the ring included; compiled code written over still checked again). Not with a diagnostic watching writes. Checked: the same save state, byte for byte, after 3 seconds of each of the 54 saved states (six of them use interleave mode). Jak and Daxter 8% faster, Kya 5%, Midnight Club 3 2.6%, Midnight Club II 1.8%.
- **Masks for divisions.** VU data and micro memory addresses wrap with a mask, their sizes being powers of two; UNPACK divided for each vector.
- **Checked.** The workspace's tests; the take's pipe against a model, on random batches and moves (4,984 moves); VU1's worker against VU1 in place, the same state each second in Jak II, Midnight Club 3 and Kya (6 seconds each).
- **VU1's code, again.** With all this, Jak II is at VU1's limit again. The same ceilings now: without rounding 4.5% faster, without clamping 4.5% too (Midnight Club 3 under 1%). Neither is worth what it would cost in accuracy; the rest of the programs' time is their scalar bookkeeping (stall checks alone are 11 to 17% of their code).
- **Frames a second,** before (D169) and after, means of two interleaved runs. Chromium: Jak II 35.5 to 43.5 (HEAD's two runs were 33.7 and 37.4; 37.1 in an earlier pair), Kya 40.2 to 47.1, Jak and Daxter 47.0 to 54.7, Midnight Club 3 31.5 to 35.0, Midnight Club II 80.4 to 86.8, Nightfire 75.3 to 83.4, GTA III 86.3 to 89.8. Firefox: Jak II 33.1 to 37.2, Kya 37.9 to 42.0, Jak and Daxter 42.0 to 46.6, Midnight Club 3 28.1 to 29.9, Midnight Club II 72.6 to 75.8, Nightfire 67.9 to 75.2, GTA III 76.0 to 83.2. Jak II is at VU1's limit again (busy 97% of the frame), Kya at the GS worker's.
- **Tried, not kept.** Joining the parts in JavaScript only (no gain: the second copy stayed). The triangle's attribute planes computed a weight set at a time, for SIMD (`prims::triangle`): no gain. Skipping the stall checks of compiled blocks for VF registers known not to be pending (`vf_pending`): the code grew 4% instead, Jak II's hot blocks being too short to drop a check, and Jak II lost 6%. It showed one thing worth noting, kept.
- **Results ready long ago.** A VF register not written for 2^31 cycles of VU1 seemed pending again as the cycle count wrapped, and the next pair reading it stalled about 2^31 cycles (landing Q's pending result early). The interpreter saw it at any pair, compiled blocks only in their first three cycles, so the two could differ. Once every 2^30 cycles, at a program's start, the results ready long ago are now made ready at the current cycle: none is ever 2^31 cycles old (a test runs a program 2^30 cycles apart three times).

## D171. Texture uploads packed, the IOP's waits skipped

D170 left Kya limited by the GS worker, and Midnight Club 3's IOP busy all the time in a sound thread's loop asking for the time.

- **Packed pixels.** Uploads (`Command::Pixels`) carried one u32 per pixel, even for 4-bit textures. They now carry the pixels as they came, `bits(psm)` bits each from the low bits up (`count` pixels), words copied straight when they fill whole words (`record_words`); the `pixels` kernel unpacks them. A 4-bit texture takes an eighth of the words. The GS memory hashes of all 54 states are the same as before; a test mixes the three ways of recording in 9 formats. Chromium: Kya +2%, Nightfire +4%; Firefox: Kya and Jak +2%.
- **The IOP's waits (`iop_wait.rs`).** The EE's way (D145, `ee/wait.rs`) for the IOP: at a jump's landing, the loop from there back to it is run by itself, seeing the timers' counts foretold for the slices to come; if two passes at those times go on as the first did, the IOP is held in the loop without running it. When it leaves (an interrupt, the EE reaching in, a change in what it reads, or the time it waits for), the last passes are run again with each slice's counts, from the memory as it began, so that the machine is the same to the byte as if every pass had run (all 54 states, 3 s each, with and without).
- **The pass before.** Ace Combat's loop goes by the count the pass before read, several passes a slice: a pass's check must cover the one after it (`stays` runs `DEPTH` passes at the slice's counts). A test sweeps limits; the old check fails it.
- **Worth it.** Waits of an anchor skipping less than 4 times what finding, checking and settling them ran one by one are set aside a while (Ace Combat's are short); probing stops after a slice where the IOP idled (most games). The usual way runs as it did: the watched slices are a copy apart (`run_watched`, the CPU's steps through another bus type, `Watched`), as is settling's work.
- **Results.** Midnight Club 3 +9% Chromium, +16% Firefox; Midnight Club II +18%, +27% (both now VU1's). Games without waits pay 1 to 2% (Ace Combat, Nightfire, Kya, Jak), some of it with waits off: kept for the gains. Rayman Raving Rabbids, Yetisports, Jak X and Tekken 5 keep busy IOPs with real work (threads meeting on semaphores): nothing to skip.

## D172. VU1's stalls bounded, flag history by kind

D171 left Midnight Club 3, Midnight Club II and Jak II limited by VU1 (its worker 95–97% busy). A profile of the compiled programs (V8's `--perf-prof`): scalar code and branches over half their time, rounding about a tenth.

- **Bounded stalls.** Where a stall can only be worked out at run time, CYC moves to the current cycle (`rebase`) and the registers known before were forgotten: every read in the next 3 cycles was checked at run time, and each check rebased again. `Pipe::bound` keeps, per register, the cycle it is ready by at the latest; a read after it needs no check. Jak II's two main programs went from 229 and 284 run-time checks to 35 and 38. Jak II +10% Chromium, MC3 +4%.
- **Flag history by kind.** The flags of the four instructions before a flag instruction go to the history (D150). FCEQ, FCAND, FCOR and FCGET read only the clip flag: before them, only the clip flag is stored, without working out the lazy MAC and status flags. At a block's end, the blocks after it are searched for which kind is read. Midnight Club 3's main program has 458 `if`s left of 2,247.
- **Tried, set aside.** VI registers in locals: no change (dropped). One function per program (no groups): ±2%, Jak II lower. Programs without any flag history ran +16% in MC2, but they compute other things: FCGET reads a stale clip flag and the game culls differently, so that ceiling was not a real one. Computed jumps (JR) still write the whole history: their targets may be unknown, and the interpreter reads it.
- **Firefox, tried.** Firefox runs EE blocks about 40% slower than Chromium (Jak). SpiderMonkey's code for a block is much the same as V8's (seen with `wasmDis` in a shell built with `--enable-jitspew`, the blocks dumped by the boot example's `EEDUMP`), but its tail call to a block of another module switches instances. The blocks run lately compiled again into one module, every 1,200 frames: no gain once warm (−2 to +1%), slower while the new module is in the baseline tier. Tail calls off in Firefox: 1% slower. Left out.
- **Firefox warming up.** With its baseline compiler off, Firefox ran Jak II at 52 frames a second instead of 38, Jak at 55.5 instead of 47, measured from the 160th frame; from the 900th or 2,000th, within 1 to 5% (D161 found the same). Firefox 162 tiers lazily: a function is optimised once a counter of about 7,500 + 1,000 per byte of its code runs out, at most 127 a call or loop turn (`WasmHeuristics.h`, `BlockSizeToDownwardsStep`; a third of that in modules under 150 KB), so a 50 KB group of a VU program needs some 400,000 calls. The first 10 to 20 seconds after loading are slower in Firefox; not addressed (D160's early calls gained 9% there, D161 replaced them).
- **Checks.** The VU fuzz check (20,000 cases over the steps, all states compared, `flag_history` included) and the real-program check (`check-ps2-vu.mjs`, which takes `WASM_DIR` now) on MC3, Jak II, MC2 and Kya: the same. The boot example's `VUDUMP=dir` writes the micro memory and the hottest programs compiled, for `wasm-tools print`.
- **Results**, Chromium / Firefox: MC3 +10% / +4%, MC2 +8% / +8%, Jak II +11% / +3%, Jak +6% / +2%; Kya, R-Type ±1%.

## D173. UNPACK straight into VU memory, strips without shifts

After D172, Midnight Club 3's VU1 worker spent about 18% of its time unpacking (VIF1's `unpack_words`): V8 compiled it into one large function, its values spilled, every element read with a bounds check. The worker's code is not short of instruction cache (IPC 2.9, few L1i misses): smaller compiled VU programs would not help it.

- **UNPACK straight into VU memory.** Unmasked UNPACKs of the usual shapes (every vector takes data, MODE 0, 1 or 2) are written by `unpack_plain`, a small loop of its own: the data read 64 words at a time into a buffer, each vector stored as one quadword (`VuSink::data`, for VU0 and VU1 when VU1 runs here or in its worker). MODE 2 (the row adds up) came this way too: 12% of MC3's vectors. VU1 busy 0.5 to 0.8 ms less a frame in MC3 and Kya.
- **Strips and fans.** The GS's next vertices were shifted with `Vec::remove`, a copy of a length known at run time (`memory.copy`, a call in wasm): now moved one by one.
- **Tried, set aside.** The attribute planes of triangles two at a time (f64x2) in `prims::setup`: the same results, but Kya 16% and Jak II 10% slower in both browsers. Left out. Compiling without bulk memory (`-bulk-memory,-bulk-memory-opt`: copies through compiler-builtins' `memcpy`, though V8's `memory.copy` costs 4.6 ns for 96 bytes against 1.3 ns as six vector loads and stores): 1.5 to 8% slower everywhere. `prims::setup` inlined into `submit`, a primitive's pages read by reference in `Batch` (fewer copies a primitive): ±1%; the references kept.
- **Checks.** The boot example's end state over the 54 states, against D172's: the same.
- **Results**, Chromium / Firefox: MC2 +1.7% / +1.0%, MC3 +0.5% / +0.4%, the others within ±1%.

## D174. The IPU's bits read inline, its IDCT without zero rows

R-Type Final's benchmark scene is a movie: the IPU took about 20% of the emulation worker (`Bits::peek` alone 4%, a call for every few bits).

- **Bits read inline.** `peek`, `get`, `skip`, `Vlc::read` and `peek_partial` inline; `peek_partial` checks first whether the bits are there, the end of what was sent handled apart (`peek_end`, as before).
- **IDCT without zero rows.** Most rows of coefficients are zeros: they are left out of both passes. Their terms are zeros, which change no sum: the same results.
- **CSC** writes a macroblock into a buffer, then the output once.
- **Checks.** The IPU's tests; the boot example's end state over the 54 states and after 20 s of R-Type's movie: the same.
- **Results**, Chromium / Firefox: R-Type +2.1% / +2.3%; Jak, Kya within noise.
- **Seen, left.** In the movie, a thread waits for work by calling RotateThreadReadyQueue in a loop (0x159280): with the EE's waits skipped (D145), it still runs 300,000 times in 3 s (35 passes between two waits found), about 16% of the EE's instructions with the kernel's thread switches. Looking first where the last wait was left, when the EE comes back within two of its passes: 406 M of the EE's cycles skipped in 3 s instead of 354 M, the same end state over the 54 states, but R-Type 6% slower in both browsers: the tries run in the interpreter, which costs more there than the compiled loop they skip. Left out. The VU compiler's blocks falling through to the next one in their function (no dispatch at a branch not taken, or a jump to it): within ±1.5%, left out. Measured after, Jak in Chromium: of the emulation worker's instruction cache refills, EE blocks take 11%, the Rust core 21%, VU0's programs 6% (33 WebAssembly operations an EE instruction): compiling them smaller would not pay for itself. The GS worker, the busiest thread there, spent 27% in `prims::setup` and 20% copying (`writeBuffer`, VU1's data, zeroing its buffer). Only the attribute planes a primitive uses (the same GS memory over the 54 states) and VU1's data into a buffer kept: Kya +2.6% in Chromium, the others within ±1.7%; left out.

## D175. The IOP's timers interrupt at their cycle

Jak and Daxter (Europe) stopped at a black screen in the browser, which picks the newest PAL BIOS of the library (2.50); natively, with 2.00, it started. With any BIOS from 2.20 on, the IOP died in the game's OVERLORD.IRX: its ISO thread sends a message to the main thread from its own stack (`SendMbx`) and returns; the main thread polls the mailbox (`PollMbx`, then `DelayThread(100)`). The sender's next calls write 0xFFFFFFFF over the message's link; when the main thread's alarm came within those ~117 instructions, its `PollMbx` read through it: an address error in the IOP's kernel, the EE idle ever after. The kernel's code is the same under every BIOS: only the timing moved. A sweep of seek times (+0 to 11,500 IOP cycles, 120 values) showed a race the game itself has: 2.00 also lost it at 2 of them. PCSX2 (2.8.2, BIOS 2.50) wins it, with no fix for the game in its database.

- **At their cycle.** The IOP's timers counted at the end of each slice (64 IOP cycles), their interrupts with them: up to 64 instructions late. A slice in which a cycle-counted timer reaches its target or its end now runs up to that cycle, counts the timers there (`Timers::early`, the slice's end counts the rest), then runs the rest, as PCSX2 raises its IOP counters' interrupts at their cycle. The cycle of the next interrupt is kept (`Timers::due`) and found again only after a write, an interrupt, a return to zero or a wrap: walking the six timers every slice cost 1 to 2.5% in the browsers.
- **Waits.** The IOP's waits (D171) are neither held nor found over a slice where a timer interrupts (`timer_due`): their passes would take it at the slice's end. Without it, Midnight Club II and 3 ended differently with waits.
- **Tried, set aside.** Only timers unmasked in the INTC splitting a slice: Midnight Club II ran differently (VU1 busy 8.5 to 13 ms a frame), 27 to 32% slower.
- **Not settled.** The race is the game's: the sweep with this change still loses it at 6 of 240 seek times (3 before), 2.00 and 2.50 alike. Jak boots with every PAL BIOS at today's timing; a later change of the IOP's timing could lose it again, so Jak is checked with 2.00 and 2.50 after such changes.
- **Checks.** Jak to its title with BIOS 2.00, 2.20 (three), 2.30 and 2.50, waits on and off. The 54 states' end, waits on and off: the same. Survey of 50 games, 180 s: no panics, its distance to PCSX2's shots 230.0 against 229.9.
- **Results**, Chromium / Firefox: R-Type −1.4% / −0.3%, Jak −1.2% / −0.2%, MC3 +2.4% / +1.0%, the others within ±1%.

## D176. The i.LINK controller answers its drivers

Gran Turismo 3 and Gran Turismo Concept stayed on a black screen: their PDI1394.IRX starts the i.LINK (IEEE 1394) controller at 0x1F808400 by writing 2 to its control register 2 (0x10), then waits for bit 3 there (the link's clock running, SCLK OK). The controller's registers were kept as written, so the IOP waited for good, 97% busy, the EE idle.

- **A link with nothing plugged in.** `ilink.rs`, from PCSX2's model (`FW.cpp`): the node ID (0x00) reads 0xFFC00001 (bus 0x3FF, node 0, valid), the link's version (0x7C) 0x10000001; control register 2 reads 8 once written; control register 0's bit 23 (bus ID reset) clears itself; the PHY's registers are written and read through 0x14 (bit 30 writes, bit 31 reads, the answer in bits 0 to 15 with the RRx interrupt, bit 30 of 0x20, when 0x24 lets it through: the IOP's interrupt 24, FWRE); the interrupt status registers (0x20, 0x28, 0x30) are written 1 to clear. Nothing else is modelled: no packets, no other node.
- **Saved with the machine.** The registers stay in the IOP's other registers (`IopBus::regs`), the PHY's 16 under keys no physical address takes: no new state format.
- **Checks.** Gran Turismo 3 to its arcade mode, Gran Turismo Concept to a race's menu; Gran Turismo 4 was already starting. The 54 states' end: the same.

## D177. VIF channels in modes 2 and 3; VU T bits interrupt the EE

Final Fantasy XII and The Sims stayed on a black screen.

- **VIF channels in modes 2 and 3.** Final Fantasy XII drains its memory FIFO through VIF1 started with CHCR 0x14D: mode 3, neither normal (0) nor chain (1). Taken as normal mode with no quadwords, the channel ended at once; the game waited for VIF1's tag address to catch up with the scratchpad's. As PCSX2 starts its VIFs (`dmaVIF0`, `dmaVIF1`): a VIF channel in mode 2 or 3 reads tags when it starts with no quadwords, else moves them and stops (`Bus::dma_chain`, `chain_end`). The other channels keep their modes.
- **T bits.** The Sims's VU1 thread starts VIF1, then waits on an event its VU1 interrupt handler (INTC 7) signals: its microcode's T bits, which FBRST's TE1 (0x800) turns on. Neither VU stopped at a T bit, nor raised an interrupt. As PCSX2: with TE on (0x8 for VU0, 0x800 for VU1), a T bit ends the program after its instruction (after the delay slot, on a branch) and raises the VU's interrupt (`Vu::t_enabled`, `t_stopped`); the D bit stays ignored, as PCSX2's recompilers leave it. Compiled programs stop before a T bit's instruction, the interpreter taking it.
- **VU1's T bits through its queue.** VU1's work runs at syncs (D57), here or in its worker (D140): its T stop is recorded with what it sent the GIF (`rec::T_STOP`), and the sync replaying it raises the interrupt, VU1 here or elsewhere alike; TE1 goes to the worker's VU1 in the queue (`op::TE`). With TE1 on, VU1's queue syncs each slice (`Why::TBit`): else nothing would run the program the EE waits on.
- **States.** TE0 and TE1 come back with the state (format 11); older states load with them off.
- **Checks.** Final Fantasy XII to its memory card question, The Sims to its title (and its menus in the library's survey, D179), both the same with VU1 in a thread (end state too). A T bit reaches the EE side with VU1 here, elsewhere, and elsewhere split (`t_bits_reach_the_ee_side`). The 54 states run the same (their counters at the end: the state format changed).

## D178. A DMA channel's call stack outlives its restarts

Midnight Club: Street Racing showed no menu after its movies, then black, then white, while its logic went on to the race as in PCSX2.

- **Cause.** Each frame, its VIF1 list sets up the camera and clears the screen, then CALLs with its IRQ bit set (TIE on): the chain stops there. The DMA handler points TADR at a RET with no data and starts the channel again: the RET returns after the CALL, to the rest of the frame (menus, title, race). Ours kept the return addresses apart, emptied at each start: that RET ended the chain, and only the clear reached the GS.
- **Fix.** As on the console, and as PCSX2 has it: CALL pushes the address after its data into the channel's ASR0 or ASR1 (offsets 0x40, 0x50) and counts it in CHCR's ASP (bits 4-5); RET pops it. A RET with ASP at 0 ends the chain, as before, and so does a third CALL. Starting a channel clears nothing: the stack goes with the CHCR the game reads back and writes. The old field stays in the machine, unused, so that states keep their layout.
- **Left.** During the movies the game shows an interlaced field-mode picture with DISPLAY2's DH at 1023: we show 512 lines, two squashed copies; PCSX2 limits the height to the video mode's lines. Display only.
- **Checks.** Midnight Club through language, title, menus, car selection and into a race, in PCSX2's order and at about its times (`a_ret_after_a_restart_returns_from_the_call`). The 54 states run the same.

## D179. The GS's interrupts: unmasked when pending, VU1's on time

Tony Hawk's Pro Skater 4, Underground and Underground 2 stopped at their loading screens or title art; Proving Ground crashed into the kernel's exception loop. Their frames go on from the GS's SIGNAL interrupt: its handler kicks path 3 and VIF1 for the next packet.

- **Unmasking raises what is pending.** The handlers mask SIGNAL on entry (IMR 0xFF00) and unmask it on leaving (0xFE00). A SIGNAL in between set CSR's bit, raised nothing, and nothing raised it after: the frame's next DMA never came (THPS4: CSR's SIGNAL set, IMR letting it through, no GS interrupt in the INTC, both channels idle). As on the console, and in PCSX2's `IMRwrite`: an IMR write that unmasks an event CSR holds raises the GS's interrupt (`Privileged::unmasked_pending`).
- **VU1's SIGNAL on time.** VU1's GIF data waits in its queue for a sync (D57): a SIGNAL in it reached the GS up to a frame late. Proving Ground's handler then ran after the next frame had reset its lists, and read through a null pointer. With SIGNAL unmasked, the queue now syncs at the slice's end when its work may write it (`Vu1Queue::signal_queued`, `Why::Signal`): DIRECT data writing SIGNAL, or VU1's programs having written it before (seen in CSR after a sync). The same with VU1's worker or without; with it, DIRECT's signals are written without waiting (`Vu1Queue::signal`, D152). SIGNAL alone: counting FINISH and LABEL too, Kya (which writes them each frame) waited for VU1's worker each frame, 25-28% slower in both browsers; syncing at every slice with work queued, as first tried, made Midnight Club 3's syncs 50 times as many.
- **Left.** The flag that VU1's programs write signals is not saved: after a state loads, it comes back with the first sync that sees them. Underground and Underground 2, now in their menus and levels, draw purple and green blocks over their backgrounds and lose their skaters' models: a drawing problem they did not reach before (the VUs' adder, D180).
- **Checks.** THPS4 into a level and its pause menu, Proving Ground to its skater's name, Underground to its difficulty menu (90 s). The 54 states run the same (Kya and Midnight Club 3 make no such sync). The library's survey (92 games, 180 s, with D177 and D178): no panics, no game drawing less; THPS4, Underground and Underground 2 in their levels, Proving Ground, Downhill Jam and American Wasteland further on.

## D180. The VUs' adder keeps one guard bit, for the games that need it

Tony Hawk's Underground and Underground 2 drew orange and green stripes over whole frames, and garbage over their menus. VU1 builds each batch's GIF tag with float sums: a vertex count plus large constants (1.5 × 2^39, then 196,616), the tag's NLOOP, flags and NREG read from the result's bits. One unit too few there gave NREG 2 instead of 3 (0x202EC000 for 0x302EC000): the GIF read the vertices' three registers two at a time, and the rest of the packet as tags. PCSX2 sets VU1's rounding to nearest for every Tony Hawk's game in its database ("crashes without"), a stand-in for the adder it does not emulate.

- **The console's adder** (ps2autotests' vu/games triace; Nneeve's notes on the PCSX2 wiki) aligns the smaller addend to the larger's exponent keeping one bit below the larger's last (a guard bit), drops the rest (nothing sticky), adds, and rounds toward zero. D119 rounded the exact sum toward zero: the same when the signs agree, but when they differ and bits are dropped the console's result is a unit larger in magnitude.
- **Exact adds** (`Vu::exact_adds`): `vu::add` and `vu::sub` align their operands first (`vu::align`: the smaller's bits below the guard bit cleared, all but its sign when 25 or more exponents below; a denormal weighs as the smallest exponent), for every upper instruction's add and subtract, MADD's and MSUB's included (the product rounded first, as before). The compiled code works on four lanes at once (`Emitter::align`). Usually in f32: with g the guard bit's weight (2^(E - 151), E the larger exponent), each addend becomes trunc(x / g) * g, exactly (powers of two; the larger a multiple of g already), a dozen SIMD operations. Where a lane's E is under 25 with an addend not zero (below 2^-102, where g would be a denormal and 1 / g beyond f32's range), with masks instead (-2^(d-1) made through a float's exponent, WebAssembly having no per-lane shifts). That edge matters: cut at 2^-126 there, as a first version did, Underground 2's intro scenes lost their characters. MADD and MSUB round the product, align and add, as macro mode does, rather than the fused `rz_madd`.
- **For the games that need it.** Exact everywhere cost the compiled code too much: against D179, Midnight Club 3 8-13% slower in the browsers, Midnight Club II 7-9%, the Jak games 1-5%, Kya 1-2%, VU1's busy time a fifth longer (about 45% of the adds' lanes have operands of opposite signs, so a test to skip the alignment would rarely skip). Masks everywhere were twice as costly. So, as PCSX2 does with its database, the VUs add exactly for PCSX2's Tony Hawk's games only, by the executable SYSTEM.CNF boots (`vu::exact_adds_for`, set by `Ps2::insert_disc`; kept across VU resets and state loads, sent to VU1's worker, op::EXACT); the others compute as before. Both VUs, the console's sharing the adder (PCSX2 changes VU1's only; Underground 2 draws its scenes with VU1's alone too, slightly differently). The VU compiler keeps the flag its programs were compiled for and compiles again when it changes (`VuJit::exact`); the EE's compiler compiles VU0's macro-mode adds as it is too, and forgets every block when it changes (`Jit::forget_all`: the disc comes after the BIOS ran compiled). A check as the blocks run instead cost the Jak games and Kya 2% in Firefox. The boot example's `EXACTADDS=1` turns it on whatever the disc (the hardware tests).
- **Left.** The EE's FPU likely shares the adder (PCSX2 aligns its FPU's adds so by default): not done.
- **Checked.** Tests of the guard bit (tiny addends and denormals included), of the games' serials and of resets keeping the flag. The VU fuzz, both ways (half its cases exact): no differences in 80,000 cases. The EE's and VU1's compilers against the interpreter in the browser's module, from a state in Underground 2: the same every second. ps2autotests: vu/games triace matches the console exactly with `EXACTADDS=1` (a line off without); the other VU tests as before. Underground from a state in its Create Options menu: the stripes gone, the menu and skater drawn (as with nearest rounding, which was tried first). The library's survey with every game exact (92 games, 180 s) against D179's: no panics; Underground's menus with their room and skater, Underground 2's intro, training area, pause menu and level with the skater, all garbage before; 27 games drew a little differently (animations and physics shifted), none worse. Per game, the eight Tony Hawk's games draw exactly as they did with every game exact (the same primitives and frames); the 54 states of other games end as with D179; in the browsers, against D179, Midnight Club 3 and II, the Jak games and Kya within noise (-1.3% to +3.1%).

## D181. The FPU computes as the console's units do

The EE's FPU computed in f64 and rounded the exact result: toward zero for adds and multiplies, to nearest for DIV, SQRT and RSQRT. ps2autotests' cpu/ee_fpu had two tests off (muldiv by 18 lines, sqrt by 7). Since PCSX2 is no ceiling (its own FPU fails the same lines), each unit is now modelled as the console has it; the hardware facts come from PCSX2's recompilers (the adder) and the research behind PCSX2's soft-float work (its pull request 12001, not merged: the multiplier, the divider and the square root unit), checked against the console's results in the tests. Texel's code is its own.

- **The adder keeps one guard bit.** As the VUs' (D180): the smaller addend's bits below one under the larger's last are dropped, then the sum rounds toward zero. `vu::align_bits` aligns ADD.S's, SUB.S's, ADDA.S's, SUBA.S's and the MADD family's addends (ACC and the product) before they become f64s; the compiler does it on scalar i32s without branches (`Gen::fpu_aligned`). For every game, as PCSX2's recompilers have it: about 1% slower in Jak's games, nothing measurable elsewhere.
- **The multiplier is not commutative.** Its 48-bit product is exact but for bit 15, which comes out of a carry-save tree of radix-4 Booth partial products that leaves out some low bits: sometimes 2^15 low, one unit low once cut, in one operand order only (1.0 × 0x3FFFFFFF is 0x3FFFFFFE, 0x3FFFFFFF × 1.0 is 0x3FFFFFFF). `fpu::product` computes it in f64, the tree only where it can matter (the exact product's bits 15 to 22 zero).
- **The divider and the square root unit.** A radix-2 SRT recurrence (the remainder in carry-save form, a digit of -1, 0 or 1 chosen from an estimate of its top bits), 25 steps, no final correction: the result is neither rounded to nearest nor cut (3 / sqrt(3) is below the nearest, 1 / sqrt(25) above the cut). Rounding to nearest gave another result for about 18% of divisions and 26% of roots. `fpu::divide`, `fpu::square_root`; RSQRT is the one divided by the other.
- **These two per game.** Games' multiplies hit the tree's case far more than random operands do (round numbers: 60% of Midnight Club 3's, 1 in 14 low), and Jak II divides two million times in three seconds: compiled with the multiply handed to the interpreter then, and the divides always, the games ran 2 to 9% slower in the browser (Midnight Club 3 -8%, Jak II -6%). So they serve the games PCSX2's database gives another EE rounding mode or its FPU multiply fix (221 executables: its stand-ins for these units, `fpu::EXACT_UNITS`, generated from its GameIndex), set with the disc and kept across state loads as D180's flag (`Ee::exact_fpu`); the compiler forgets its blocks when either changes. The others multiply exactly and divide to nearest, as before, but for RSQRT's quotient, now cut (as PCSX2's interpreter: closer to the console's, one sqrt line left), compiled as before. `EXACT_FPU=1` or `0` in the boot example overrides the list.
- **Left.** The VUs' DIV, SQRT, RSQRT, their multiplier and their EFU likely share these units' designs: still computed from the exact results (the lower instructions' DIV, SQRT, RSQRT, and `vu::efu`), and their multiplies exact.
- **Checked.** Tests of the guard bit, of the products and of the divider and square root with the console's results, and of what the compiler leaves to the interpreter with and without the flag. ps2autotests with the exact units: every cpu/ee_fpu test matches the console (muldiv and sqrt were 18 and 7 lines off); without, muldiv 18 and sqrt 1; the other CPU tests as before. The EE fuzz (compiled against interpreted, the flag drawn per case): no differences in 60,000 cases. The library's survey (97 games, 180 s each): no panic, seven games another way through the same scenes (Kya, GTA San Andreas and III, Tony Hawk's Pro Skater 4, Nightfire, MX vs. ATV, Jak: The Lost Frontier), none worse; of the 54 saved states, 9 end elsewhere, their primitives within 0.01%.

## D182. The VUs divide with the FPU's divider

The EFU's ERCPR, ERSQRT and ESQRT results in ps2autotests (vu/lower efu) are those of the FPU's divider and square root unit (D181) for all 36 cases, where rounding to nearest missed 9: the VUs share its design. The EFU's divides and roots (ERSADD, ELENG, ERLENG, ESQRT, ERSQRT, ERCPR, EEXP's last step, the EATAN family's quotient) now go through `fpu::divide` and `fpu::square_root`, and so do the lower DIV, SQRT and RSQRT (`vu::quotient`, Q's value clamped as before).

- **The EFU's other operations for every game.** The compiled programs left them to the interpreter already: the recurrence costs nothing next to that call.
- **DIV, SQRT, RSQRT, ELENG and ERLENG per game.** Compiled, they call `vu_jit::helpers::quotient` through the table (`VuBackend::quotient_index`) for the recurrence (ELENG and ERLENG with the sum of squares still compiled, `vu::efu_root` for the rest). Everywhere, VU1's programs ran up to twice as long (Jak II -42%, Midnight Club 3 -33%, with ELENG and ERLENG then the interpreter's): the recurrence is long next to a wasm division, and programs divide per vertex. So they serve the games PCSX2's database gives another rounding mode for VU0 or VU1 (160 executables, `vu::EXACT_DIVIDER`, generated from its GameIndex; in the library, the Tony Hawk's games), with the disc and kept across state loads as D180's `Vu::exact_adds` (VU1's queue carries both in its EXACT byte); the others compile them inline to nearest, as before, at no cost (both browsers within noise). Tony Hawk's Pro Skater 4 pays 8 to 11% (VU1 4.8 to 7.6 ms a frame). `EXACT_FPU=1` in the boot example turns them on too.
- **Left.** EATAN, ESIN and EEXP's series: a few units off still (51 lines of efu); the VUs' multiplier, likely the FPU's (D181), still exact.
- **Checked.** ps2autotests' efu: 61 lines off before, 55 now, 51 with the exact divider (the divides and roots all match); the other VU tests and the CPU tests as before. The VU fuzz (compiled against interpreted, the flag drawn per case): no differences in 60,000 cases.

## D183. Path 3's plain data in runs

Tony Hawk's Pro Skater 4 sends about 280,000 quadwords a frame through the GIF's DMA (path 3), mostly textures: Chromium's profile had the DMA loop at 11% of the EE's thread and the GIF's writes at 6% more. Each quadword went through `Bus::path3` alone: VU1's queue asked whether to sync or place the path after its work, then `Gif::write`, one record each for the GS's worker.

- **After each quadword, the rest of its packet's plain data at once.** IMAGE data, or PACKED data without A+D (none of it can write SIGNAL, FINISH or LABEL: `Gif::plain_run`), goes to `Gif::write_bytes` in one call, one record. The checks done for the quadword before it hold: no VU1 work comes while the DMA runs. MADR and QWC are set after each step; a paced path 3 still stops at its packet's end.
- **Speed.** THPS4 +15% in Chromium, +18% in Firefox; Kya +9% and +11%; Midnight Club II +5%; Jak and Daxter and Jak II +1 to +5%; Midnight Club 3 the same.
- **Checked.** The 55 saved states end the same, 3 seconds each. In the browser, the GS's work per frame is the same (THPS4, Kya, Midnight Club II: batches and primitives).

## D184. The displayed height capped at the video mode's

D179 left this: Midnight Club's movies showed two squashed copies of the picture, one above the other. Donald Duck: Quack Attack's movies (Ubi Soft, Disney Interactive) do the same. Both set DISPLAY's DH to 1023 in interlaced field mode: we read 512 lines of a field picture that has PAL's 288, the second half past the picture.

- **Fix.** As PCSX2, which limits the height to the video mode's: DH is capped at the mode's lines (576 a frame for PAL, 480 for NTSC; half that a field, or not interlaced), then divided by MAGV and halved in field mode (`Privileged::display_height`, for the software read-out and the GPU's). A mode SYNCV shows as neither PAL nor NTSC (progressive modes) is not capped. The page shows the picture at 4:3 whatever its line count.
- **Checks.** Donald Duck's and Midnight Club's movies one picture each, 640×288, as in PCSX2's frames. None of the 55 saved states reaches the cap (a probe over 3 seconds each), nor do their pictures change (`the_display_height_is_the_video_modes_at_most`).

## D185. Interrupts taken when COP0 turns them on

EyeToy: Play Sports stopped on a white screen after its logo; PCSX2 goes on to its language and memory card screens. Its main thread streams the disc in double-buffered slots: it asks for a read, then waits for the read's callback to mark the slot, calling GetThreadId and FlushCache back to back meanwhile. The EE was nearly always in the kernel, with interrupts off, and in the game's code only for the few instructions between two system calls. We took interrupts at the end of each slice (512 cycles): after 30 seconds, not one slice end in a million found the EE in the game's code. The pending interrupts (the vertical blanks, a timer, SIF0's DMA) were never taken, the callback never ran, and the main thread waited forever.

- **Fix.** As on the console, and as PCSX2 tests for interrupts after ERET and EI: an instruction turning interrupts on (ERET leaving the kernel, EI, MTC0 to Status) takes a pending one before the next instruction (`Ee::cop0_op`, which reads the interrupt lines again). Compiled blocks end at COP0 instructions, which run through the interpreter's code, so both paths do it.
- **Checks.** Play Sports to its language screen, and with the survey's presses to its memory card screen as PCSX2 does. Hardware tests unchanged (51 of 55; the 4 others pass with the exact units). 12 of the 55 saved states end otherwise after 3 seconds (interrupts at other moments). Survey run78 (97 games, 180 s, with D183 and D184) against run77: no panics; against PCSX2's references (87 games), the distance falls from 737 to 581: Play Sports 166 to 3, Jak X, Donald Duck (D184) and San Andreas closer, none further but Vice City, whose loading art is drawn at random.
- **Speed.** The same within noise (Chromium and Firefox: THPS4, Jak II, Kya, Midnight Club II); Jak II's 300 frames from its state draw the same work at the same speed.

## D186. The divider's results remembered; its steps without branches

The exact divider and square root unit (D181, D182) run a 25-step recurrence, about 80 ns a call natively; the Tony Hawk's games divide about 35,000 times a frame through VU1's DIV and RSQRT, and the divider cost them 8 to 11%.

- **Fix.** The results are remembered: 4,096 entries each for the divider and the square root, at a hash of the operands, the operands kept beside the result (`fpu::divide`, `fpu::square_root`; one table per thread, as VU1's worker and the EE divide apart). Games divide the same values again and again: 15% of THPS4's divisions repeat the one before, two thirds are among the last 4,096. A hit costs about a quarter of the recurrence. The recurrence's steps choose with masks rather than branches: its digits follow no pattern a processor predicts (82 ns to 77 ns).
- **Checks.** The same results as before on 200 million pairs of any operands (repeats and collisions among them) and every square root mantissa (a test against the previous code, not kept). Hardware tests unchanged (51 of 55; 53 with the exact units, their outputs the same as before); the 55 saved states end the same after 3 seconds.
- **Speed.** THPS4's VU1 busy 7.1 to 6.1 ms a frame in Chromium, 9.5 to 8.0 ms in Firefox; its frame rate +3% and +6%, within the noise of one run (Kya, which does not divide exactly, moved +3% and -2%).

## D187. VU1's signals run beside the EE for a while

THPS4 waited for VU1's worker about 6 ms a frame in Chromium and 8 ms in Firefox (of 20 to 24). Its VU1 programs write the GS's SIGNAL about 30 times a frame, unmasked, and its frame loop runs on those interrupts. Since D179 the EE waited for VU1's work at the end of the very slice that queued it, so the worker and the EE never ran together on it. On the console the interrupt only comes once VU1 has run the program. PCSX2's VU1 thread delivers it whenever it gets there, but a build without these waits stalled THPS4's drawing, and D179 saw Proving Ground crash with a signal a frame late.

- **Fix.** The worker starts on the queued work at once; the EE waits for it only after `SIGNAL_LATE` (64) more slices, about 0.1 ms of the console's time, unless something else syncs first (`Bus::advance`, `Vu1Queue::start`). The lateness counts EE slices, not the worker's speed, so runs stay the same from one machine or browser to the next.
- **Choice.** THPS4 in both browsers, two rounds each: 16 slices gained 1 ms of waits but little frame rate; 64 slices +6.7% (Chromium) and +5.6% (Firefox); 256 slices the same as 64 in Chromium and +6.4% in Firefox. 64 takes nearly all of it with the least lateness.
- **Checks.** THPS4's pictures over 10 seconds the same with 4, 16, 64 and 256 slices. The syncs keep the same count: the EE does not reach another sync within those slices. The 55 saved states end the same but THPS4's, the only one whose VU1 work writes an unmasked SIGNAL. Survey run80 (97 games, 180 s, with D186 and D188) against run78: no panics, none further from PCSX2's references; THPS4 and Proving Ground slightly closer.

## D188. A call in a branch's delay slot returns past that branch's target

Tony Hawk's American Wasteland drew no large surface near the camera: the concrete wall behind its menus, the streets and floors in play. Its decals were there, floating over the sky; PCSX2 draws the wall and floors. Neither the exact units (D180-D182) nor products rounded to nearest (PCSX2's `vu1RoundMode` for the game) changed anything, nor did the clip flag's timing. The engine's VU1 renderer sends triangles crossing the screen's guard band to a clipper (at 0x5d9 in its microcode), which tests each of the three vertices with a subroutine, called from a loop's branch's delay slot:

```
05fa  iaddiu vi10, vi0, 3
05fd  isubiu vi10, vi10, 1
05ff  ibne vi10, vi0 -> 05fd
0600  bal vi2 -> 0682        ; in the branch's delay slot
0601  iaddiu vi8, vi13, 0    ; the call's own delay slot
0602  ibeq vi11, vi0 -> 0672 ; nothing outside: no clipping
```

On the console a taken branch's target is fetched right after its delay slot: the call runs it as its own delay slot, and returns past it (to 0x5fe, in the loop). The subroutine runs once a vertex, the third pass going through the call's own slot. We ran the same instructions in the same order but linked past the call's encoded slot (0x602): the subroutine ran once, found nothing to clip, and every such triangle was dropped.

- **Fix.** BAL and JALR in a taken branch's delay slot link past that branch's target (`Vu::link`, the target kept while the slot runs). The compiler already leaves a branch in a delay slot to the interpreter.
- **Checks.** The menu's wall and floor as PCSX2's (from the saved menu state). The 55 saved states end the same after 3 seconds (none does it). Survey run80 against run78: American Wasteland's distance to PCSX2's frames 19.8 to 9.4 (its menus, streets and floors as PCSX2's), Project 8's 4.3 to 2.0, none further; over 87 games 581 to 568. `a_call_in_a_delay_slot_returns_past_the_branchs_target`.

## D189. SingStar's microphones: the USB controller's lists, the adapter

SingStar's discs need their USB adapter (two microphones): the newer ones say "SingStar USB converter not detected" and sing nothing without it. The USB controller (D72) only counted frames, with nothing ever plugged in.

- **Controller.** The OHCI controller does what a driver asks of it (`usb.rs`): its root hub's ports report a device plugged in (connection, reset, enable, their change bits and RHSC); each frame it walks the periodic lists from the HCCA's table (interrupt and isochronous endpoints), then the control and bulk lists; it does their transfer descriptors with the device (a general one's whole buffer at once, an isochronous one's packet for the frame), retires them to the done queue and writes it back with WDH once their delay is up. Its writes to the IOP's memory are reported like DMA's (`IopBus::wrote_ram`). The ports and what is plugged in are saved as state format 12; older states load with nothing plugged in.
- **The adapter.** `usbmic.rs` describes Nam Tai's adapter (vendor 0x1415) as the console sees it: an audio class device, an input terminal of two channels (left the first player's microphone, right the second's), a feature unit (mute, volume), a streaming interface whose alternate settings 1 and 2 stream mono or stereo 16-bit PCM at 8,000 to 48,000 Hz on isochronous endpoint 0x81. Its descriptors and requests come from the adapter's documented ones (facts, gathered from PCSX2's description of the device). Each frame it sends a millisecond of samples at the game's rate: the host's (`Ps2::microphone_samples`, resampled; at most a tenth of a second kept) or a tone.
- **Host.** `Ps2::plug_microphones` and the samples go through the IOP's input, so an IOP on its own thread (browsers) gets them. In the browser, a disc whose title says SingStar has the adapter plugged in, and the microphone (getUserMedia, without echo cancellation, noise suppression or gain control) is recorded by an audio worklet into a ring the worker drains each frame (one channel sings for both players). The boot tool plugs it in with `MIC=1` (silent) or `MIC=<Hz>` (a tone).
- **Checks.** SingStar (Europe) natively with a blank memory card and a 440 Hz tone: the driver addresses the adapter, reads its descriptors, configures it, chooses stereo and a rate, reads the volume's range; the game goes from its name entry to a song, streams the microphones (168,000 packets in 300 s) and scores the tone. SingStar Kent finds the adapter (the converter's message gone). Tests of the controller's transfers, the adapter's requests and rates, and the state's format.
- **Not done.** Six discs (Cantautori Italiani, Kent, Pop Hits 3 and 4, Singalong with Disney, Take That) stop on a white screen after the converter's check, plugged in or not: a helper thread their vblank handler stops is never started again (all six run since D216).

## D190. PS2 rooms, and SingStar's two microphones there and alone

"Play together" rooms (D16, D46) played only PlayStation games, and SingStar's adapter (D189) heard one microphone device, singing for both players when it had one channel.

- **Rooms.** The server lets a room play a game of the library with a BIOS of its console, either one. The PS2's rooms run in lockstep whatever the administrators' rollback setting (D68): rollback keeps a state every frame, and the PS2's is 40 MB. The PS2's page joins rooms as the PlayStation's does: a guest gets the host's state and memory cards, what would break the members' sync (states, fast-forward) is locked, the room's chat is beside the screen; a host's game becomes the room's. A guest without the library learns the game's console from its details.
- **The module's side.** `stateChecksum` hashes the EE's registers and memory and the vector units' state, as words: not the GS's memory, drawn in another worker on some members and only output. `memoryCard` gives a slot's image. Netplay's states are gzipped by the module at once (`gzip`, `gunzip`, the fastest level, flate2's zlib-rs as the zip reader has it): the browser's compression streams advance a chunk between two frames, and a PS2 running flat out took half a minute to send its 40 MB; at once, 17 MB in a few hundred milliseconds. A member's request for a state while one is being made for it no longer starts another.
- **Microphones in rooms.** Each input packet carries its member's microphones for the frame at 16 kHz (one channel, or two), over the WebSocket only: datagram copies (D69) leave them out and are marked so, the WebSocket's copy counting. Each frame, the first controller's owners sing on the left (the first player's microphone), the second's on the right; a member holding both sings its own two on both sides. Every member gives the console the same samples at the same frame. Members holding no controller send none.
- **Samples in states.** The samples the host gave the adapter and the game did not take yet, their rate and the resampler's place are saved (state format 13): without them, a member starting from the host's state sang a little differently and drifted apart. Older states load with none queued.
- **Two devices.** The page records up to two microphones, chosen in a Microphones panel on SingStar discs (remembered in the browser): with two, each is mixed to one channel, the first player's on the left, the second's on the right; with one, its channels as they are (SingStar's own adapter, a stereo device, keeps its two apart), one channel singing for both.
- **Checks.** `scripts/check-ps2-netplay.mjs` runs three members in the module with their sessions, messages relayed as the server does and half the datagrams lost: the host from a state, a guest joining at once, another halfway while the host runs on; two sing a tone each. Jak and Daxter and SingStar (mid-song) for 20 s: every check the same. With a frame run twice on purpose (`BREAK=1`), the checks see it, the member asks for the host's state, and the room is the same again. The tones change the game's state (a silent run differs), so the samples arrive.

## D191. PlayStation Store PBPs: listed with why, not decrypted

PlayStation Store copies of PlayStation games (PS1 Classics, EBOOT.PBP) encrypt their discs' headers: the table of contents and the blocks' index (the blocks themselves are only deflated). The server refused them with a line in its log, and the library left them out without a word; the TOC check could also have let an encrypted header through as a garbled disc.

- **Not decrypted.** Undoing the encryption takes Sony's keys (the PSP's crypto engine's, then a key per game from the file's header): DRM circumvention, with the keys in the source. Texel does not carry them, nor code meant for keys an administrator would supply.
- **Listed, with why.** A PBP the server recognises but cannot play (`images::Refused`) is a game of the library without image files, its reason as its error: its page says it is unreadable and why, and Play is off. A PlayStation Store copy: "Convert it to a disc image (CUE/BIN or CHD) with a tool of your choice, and add that instead". A PSP game (NPUMDIMG) and a PSP program (nothing after its executable) say so. A file that is not a PBP stays out, as before.
- **Recognised.** A disc's TOC must be one: BCD addresses, tracks numbered from 1, the first at the disc's start, the lead-out after the last; a multi-disc table must point at discs' headers. Encrypted bytes fail these.
- **Checks.** Tests of the refusals (an encrypted-looking header, an empty TOC, a multi-disc table pointing elsewhere, a PSP game and program, not a PBP) and of the library listing a Store copy with its reason; the Popstation-style round trip still reads.

## D192. Playing without an account: discs, BIOSes, cards and states in the browser

Everyone signed in to play (D44): friends could join a room with its code, nothing else. TODO item 5: visitors choose their own discs and BIOS files in the browser, their memory cards stay there, the open-source BIOSes are theirs, and they open rooms too.

- **A setting.** Visitors, in the administrators' settings, off by default. Off, nothing changes: the sign-in page, and 401s. On, the sign-in page offers "Play without an account", the header "Your discs", Join and Play together, and three routes answer without a session: the open-source BIOSes' list (`/api/bios/open`) and their bytes, and the catalog (`/api/catalog/{console}/{serial}`: a serial's Redump name and title, nothing of the library).
- **Your discs.** A page per console, for visitors and users alike: a CUE sheet with its BIN files, or an ISO/BIN/IMG alone, chosen from the computer. The disc never leaves it: the worker reads its files synchronously (`FileReaderSync`) where it fetched the library's ranges, the same `readFile` for both consoles. A disc worker reads its SYSTEM.CNF (`discInfo`, the module's own disc code) for its serial, then its console and its title (the catalog's). It is known by a hash of its files' sizes and their first and last MiB: enough to tell two discs apart and to check a copy, without reading 700 MB.
- **In the browser.** IndexedDB (`local-store.ts`) keeps the discs chosen (with the File System Access handles where the browser has them, Chromium: Play opens them again with a permission prompt; elsewhere the files are chosen again, checked against the hash), the BIOS files added (their console from their size), the memory cards and the save states (4 slots a disc, with screenshots). The page asks for persistent storage. Cards are created, imported (an image of the console's size), exported, renamed and deleted there; a disc remembers its BIOS and its two cards, "a blank card, not kept" otherwise. The worker posts written cards and saved states to the page, which stores them.
- **BIOSes.** The server's open-source one, a user's library BIOSes (signed in), or a file of the player's own: each disc keeps its choice, and a console its last one. A state loads only with the BIOS it was saved with, as on the server.
- **Rooms.** A room plays a library game or a disc from the members' computers: the host's `load` carries the disc's identity (console, title, serial, size, hash, BIOS name) instead of a library game, checked by the server. Each member chooses their copy ("Play with your copy" for a disc this browser knows), checked against the hash; the BIOS is the server's (open-source, or a library one for a host with an account), or each member's own file, the same one. A visitor's room plays only discs from computers: the code grants no library game, and the server refuses a visitor's library game or non-open library BIOS. Rooms opened by visitors are capped (20 at once), with the name the visitor gives. When the host leaves, an account takes over first; in a room of a disc from computers, any member.
- **Checks.** Server tests for what rooms grant, local identities, successors and the loadable discs. A headless Chromium on a test server with visitors on: the sign-in page's offer, a PlayStation disc (CUE/BIN) chosen and named from the catalog, playing with OpenBIOS, a state saved to IndexedDB and loaded, a room opened by a visitor, a second visitor refused with another disc and joining with theirs, both in step; a PS2 disc (ISO) with a BIOS file of the visitor's own. Off, the routes answer 404 and 401.

## D193. Memory cards' conversations in save states

A room's guest, given the host's state, fell out of step at once in some PlayStation games (Spyro the Dragon with OpenBIOS after the host had loaded a state): the BIOS's card polling read a different byte. A memory card's side of its conversation with the console (its FLAG, whether it was written since inserted; the command under way, its step, sector and buffer) lived in the card, which save states leave out (its data is saved apart). A guest's card, inserted from the host's image, was new (FLAG 0x08) where the host's had been written; a card read or written as the state was saved went on differently. Loading one's own state mid-transfer had the same flaw.

- **Saved.** PlayStation states (format 5) end with each card's conversation; PS2 states (format 14) with each card's terminator, page and offset. On load, the cards in the slots then (the same, or copies just inserted) pick it up. Older states load with the cards as they are.
- **Rooms.** A member given the host's state inserts the host's cards first, then loads the state onto them (it was the other way round, the fresh cards then overwriting the conversation).
- **Rollback** already kept the cards' conversations with each frame (`MemoryCard::copy_from`).
- **Checks.** Tests of both formats (a card's conversation onto a fresh copy, older formats as they were). Spyro in node: the host booted, saved, loaded and ran on, a guest given its state, for 1000 frames compared: they differed after 50 frames before, the same since, compiled and interpreted.

## D194. Compressed discs, saves on local cards, covers and codes for discs from computers

D192's discs from the players' computers were CUE/BIN and ISO only; local memory cards could not show their saves; local discs had no cover and no codes. The decoders and the card parser lived in the server crate.

- **Crates.** `texel-images` holds the CHD, PBP and zip readers (and the zip seek indexes, the same `TXZIDX01` files the server keeps); `texel-cards` the PlayStation and PS2 card parsers. The server uses both as before. `texel-web-files`, a third WebAssembly module (640 KB), loads only for a compressed disc or a card page: `DiscArchive` reads a CHD, PBP or zip through the browser's `File`, `cardList`, `cardCopy`, `cardDelete` and `cardBlank` work on card images. DuckStation's build hash moved to `texel-disc`, so the browser computes it too.
- **Discs.** Your discs takes CHD, PBP and zip files (CUE/BIN in a zip, or loose images), and an SBI file chosen with CUE/BIN. The disc worker opens the file, builds a zip's seek indexes once (with progress; kept in IndexedDB, version 2's `indexes` store), identifies the disc and hashes its tracks as it hashes loose files. A CHD, PBP or zip of the same CUE/BIN is therefore the same disc: its save states, and a room's "choose your copy", where members may bring different formats. All the discs of a multi-disc PBP or zip are listed when it is chosen, and "choose your copy" tries each of them. The emulation worker reads the tracks through the module.
- **Catalog by serial.** `/api/catalog/{console}/{serial}/images/{kind}`, `/codes?build=` and `/sbi` give a disc from a computer its cover, its codes (the server's, by serial and build, as a library game's) and Redump's LibCrypt data when the serial has a single one. Like `/catalog/{console}/{serial}`, they answer visitors only when visitors are allowed. Local discs show their covers; the local player has the Codes panel (in a room, the host's codes apply to everyone, as for library games).
- **Local cards.** Each card on Your discs lists its saves with icons, free space, copy or move to another card (a fresh destination is formatted first), and delete.
- **A CHD bug, found by the rooms.** The chd crate reads a compressed hunk with a single `read` and fails when it gets fewer bytes. Local files never return fewer, but the browser's source reads ahead in 256 KiB chunks, so a hunk across two chunks failed. The game then went on without that data, and a room hosted from a CHD drifted every two seconds. CHD sources are now wrapped in a reader that fills its buffer. Reads past a track's end return fewer bytes, as a `File` does, instead of failing.
- **Checks.** Unit tests (the filling reader; PBP round trip; zip anywhere), and ignored tests comparing a real CHD and PBP with their BIN, every byte and 2000 random reads. In Node, the files module's reads of both against the BIN, and the core's host on the CHD against a guest on the BIN for 1000 frames. Headless Chromium on a test server: Spyro as CUE/BIN, CHD and PBP gives one disc with its build hash and codes; a PS1 zip (Crash Bash) gets Redump's SBI, and its index is kept and reused; covers show; a room hosted from the CHD with a PBP guest stays in step for 40 s; saves listed, moved and deleted. The same in Firefox over WebDriver BiDi, plus a save copied and a PS2 zip with the visitor's BIOS file. A room with a Chromium host and a Firefox guest stayed in step for 60 s.

## D195. Limits per visitor address

Visitors' rooms were capped for the whole server (20 at once, D192), so one visitor could take them all; the catalog and the open-source BIOSes answered anyone, as often as asked. The server did not know clients' addresses.

- **Addresses.** `limits::Client` is the connection's address (the server now serves with its connection info), unless that is a trusted proxy (`TEXEL_TRUSTED_PROXIES`: addresses or networks). From a trusted proxy, `X-Forwarded-For` is read from the end: each proxy appends the address it got the request from, so the first address that is not a trusted proxy is the client, and what the client wrote before that is ignored. A malformed entry stops the walk at the last good address. IPv4 inside IPv6 counts as IPv4; IPv6 counts by its /64, which one subscriber usually gets. Behind a proxy without this setting, every visitor shares the proxy's address and its limits: the README and the Kubernetes example say to set it.
- **Limits.** Only visitors are limited; users are not. A visitor's address may have 2 rooms open at once and open 10 per hour (`TEXEL_VISITOR_ROOMS_AT_ONCE`, `TEXEL_VISITOR_ROOMS_PER_HOUR`), and make 300 requests a minute to the catalog (names, covers, codes, SBIs) and the open-source BIOSes (`TEXEL_VISITOR_REQUESTS_PER_MINUTE`; 429 with `Retry-After`). Each limit is a token bucket per address, in memory, kept for at most 10,000 addresses before idle ones are dropped; 0 turns a limit off. Room members reading a library BIOS through their room are not counted.
- **The page says why.** A refused WebSocket tells the page nothing, so before opening a room the page asks `/api/netplay/host/check`: the same checks (accounts only, the server's caps, the address's), without using up the hourly allowance. A refusal shows its reason on the room page; it used to show "The connection to the room was lost.", and that applied to the server's caps too.
- **Checks.** Unit tests: addresses (trusted or not, two proxies, garbage, IPv6, mapped IPv4), buckets (refill, per address, unknown clients, off), and the room checks (at once, per hour, users exempt, other addresses). On a test server with low limits and 127.0.0.1 trusted: a sixth catalog request in a minute refused, another address served, a client's own addresses before the proxy's ignored; a third room refused while two are open, allowed once one is closed, then refused for the hour; in Chromium, the reason shown on the room page and a room opening once one of the visitor's own is closed. The full test of D194 passes with the default limits.

## D196. Rollback and datagrams: each room's settings

Netplay's rollback (D68) and inputs as datagrams (D69) were administrators' settings, there while they were being tried out: rollback was fixed for a room's whole life when it opened, and datagrams for each member when it joined. Whether they help depends on the players (their machines, their network), so each room's host chooses them now.

- **Settings.** A room opens with both on (datagrams only where the server listens for them). The host changes them in the room bar ("Room: Rollback, Datagrams", next to the split screen); the others see them as text, and get a chat notice when they change. The server handles a `settings` message from the host only and broadcasts the room's settings. The admin page loses both toggles; their stored rows are ignored, as unknown settings already were.
- **Rollback mid-game.** The player reads rollback when its netplay session starts. Changed during a game, the room starts a new epoch, and each member running the game starts its session again on the machine it runs, as when a room opens on a running game: the host plays on, the others take its state. Nobody reloads, so a guest playing a disc from its computer is not sent back to "choose your copy". With no game, the setting applies to the next one. PS2 games run in lockstep whatever the setting.
- **Datagrams on the fly.** Turned on, each member is told where to open its own session; turned off, the server stops forwarding them and the pages close their sessions. The server doesn't close them itself, or a page would hear of the closing before the setting and take it for a failure. A session is accepted only for a room with datagrams on. Each session in the page now cleans up only its own state, so an old session ending cannot clear a newer one's.
- **Checks.** A server test of the `settings` message (host only, a new epoch only during a game, each member's own session offered, never on where the server does not listen); the datagram forwarding test as before. In Chromium on a test server with WebTransport (a self-signed certificate trusted by its key): the host sees both settings on, the guest sees them as text; rollback turned off mid-game, both played on in lockstep with no drift for 20 s, the guest still in its game; datagrams turned off, then on again (sessions closed and opened again); rollback on again, no drift for 20 s. When datagrams were turned off, the guest's session was lost a moment before it read the setting. The two members were browser contexts of one Chromium, which shares one QUIC connection between them, so closing the host's session took down the guest's. Separate browsers have separate connections.

## D197. Netplay inputs straight between players, over WebRTC

Netplay's inputs reach the other players through the server: over the WebSocket, and as datagrams where it listens for WebTransport (D69). When players are nearer each other than the server, that detour is most of their delay. WebTransport is also missing from some browsers, which then have the WebSocket only. A WebRTC data channel between two players fixes both, and every browser has one.

- **Connections.** Each pair of members opens a peer connection with one data channel: unordered, never sent again (`maxRetransmits: 0`), created on both sides (`negotiated`, so nothing announces it). The member with the lower id offers. Offers, answers and candidates go over the room's WebSocket as `rtc` messages, which the server already routes to one member (`to`) and marks with the sender. The running game's datagrams go down every open channel, besides the server's copies; whichever comes first counts, as netplay.ts already de-duplicates. The receiver writes the sender's id into each packet from the channel's peer, whatever the packet claims. A connection that doesn't open within 15 s, or fails, stays failed for that pair: the server carries everything anyway.
- **ICE servers** (`ice.rs`): `TEXEL_STUN_URLS`, and `TEXEL_TURN_URLS` with `TEXEL_TURN_SECRET`. Each member gets its own TURN login in the welcome, valid `TEXEL_TURN_HOURS` (12): the username is the expiry and `texel-<room>-<member>`, the password its HMAC-SHA1 under the shared secret, the scheme coturn's `static-auth-secret` checks (as LiveKit and Matrix use it). The secret never leaves the server. Without STUN or TURN, rooms don't offer direct connections. Host candidates alone would only reach players on the same network, and the server is usually there too.
- **Room setting.** "Direct" joins rollback and datagrams in the room bar (D196): on at first where offered, the host's choice, switched live (pages open or close their connections). The status line shows how many are open ("direct 1/2"), and the member list shows each member's: direct, relayed, connecting, or no direct path.
- **Visitors.** A TURN relay's bandwidth is its owner's, and a login is an open relay for its lifetime. The administrators' "Visitors: direct connections" setting (off by default) decides whether rooms opened by visitors offer direct connections and whether visitors get TURN logins. Off, visitors in users' rooms get STUN only: a direct path where one exists, never the relay. Like the visitors setting, it applies to rooms opened and members joining from then on.
- **LiveKit is not used for inputs.** It forwards packets through itself, like the Texel server, so it would add nothing here. Voice chat through it comes next.
- **Checks.** Unit tests: the TURN login against Python's hmac on the same input; the servers offered (STUN only without relay, nothing without a secret); the room setting (never on where not offered, kept when left out, no new epoch). In Chromium against a coturn in a container, a room of two visitors on Spyro (CUE/BIN host, PBP guest):
  - the setting off: Direct greyed out in a visitor's room;
  - on: Direct on at first;
  - a guest limited to the relay (`localStorage["texel.iceRelay"] = "1"`, a diagnostic): both sides showed "direct, relayed", about 575 inputs down each channel in 10 s, no drift;
  - turned off, then on without the relay limit: straight ("direct"), no drift for 20 s.

## D198. Voice chat in rooms: tried, withdrawn

Voice chat through a LiveKit server (commit 9e97819) was built and tested, then withdrawn: rooms don't need it, players talk over something else. What was wanted was LiveKit carrying SingStar's voices, which it can't do for the emulation:

- SingStar's microphones change the game's state (scores, the pitch bars), so every member must give the emulated adapter the same samples at the same frame, or the room drifts apart. That is why each member's microphones go inside its input packets, over the WebSocket, as exact 16-bit samples tied to frames (D190).
- LiveKit's audio is Opus: lossy, decoded a little differently by each receiver, with packet loss concealment inventing what was lost, and played out of a jitter buffer that follows no frame. Fed to the emulation, it would differ between members.
- Its data packets would arrive exactly, but through the LiveKit server, a relay like the Texel server: no quicker. The direct connections (D197) are the path that can be quicker.

The router's LiveKit key for Texel goes too (the user's NixOS configuration). The administrators' setting keeps its D197 name (`visitorsDirect`).

## D199. Discs from the computer on the Games, BIOS and memory cards pages

"Your discs" (D192, D194) was a page of its own: a disc from the computer had a row there, no details, and its own card and BIOS lists, apart from the library's. The tab is gone; its parts went to the pages they belong to:

- **Games.** "Add a disc from this computer…" in the page's head. The browser's discs are listed with the library's, marked "On this computer" in the Dump column, with the same search, sorting and filters; their Redump names, tags and details come from the catalog by serial (`/api/catalog/{console}/{serial}/details`, cached for the page load). A visitor sees only their discs, and an empty list says to add one.
- **A game page.** `#/game/local-<hash>`: the library game's layout (cover, title screen and screenshot, description, facts), with the disc's volume, files and size, its BIOS and cards, Play (which asks for the files again where the browser keeps no handle) and Forget. `#/local/<console>` leads to Games; the player's Quit leads back to the disc's page.
- **Users' saves on the server.** A user's disc from the computer plays with their server memory cards and save states, like a library game, keyed by its serial (`serial-<serial>` as a game id; `disc-<first 40 hex of the hash>` without a valid serial), so a library copy of the same game shares them. The worker keeps the page's local path only for visitors (no game id). The server takes those ids in the save routes (`local_save_key`), keeps a local BIOS as `local:<first 56 hex>` (the column is 64 characters wide), and gives the last BIOS and cards by `GET /api/games/{id}/last`. A disc has no library console, so the cards set for it must be the user's and of one console. Visitors keep theirs in the browser, as before.
- **Moving to the server.** The disc's page offers a user the save states that browser still keeps for it ("Move them to your account"); the memory cards page lists the browser's cards with "Copy to my account" (a new card, the image uploaded).
- **BIOS and cards pages.** The BIOS page gets "From this computer" (the player's files, added and removed; for visitors also the open-source BIOSes, as they see no library table). Visitors get a Memory cards tab with their browser's cards (saves, import, export); users keep theirs in the account menu. local-page.ts became the parts these pages use.
- **A bug found on the way.** Uploading a card image sent `upload=1`, which the server's boolean query refuses: "Replace…" on the memory cards page had failed since it was written. It sends `upload=true`.
- **Checks.** A server unit test of the local keys. Browser tests: a visitor (the old address, the tabs, an empty list, a disc added and played, its page with the catalog's details, the list, the BIOS page, a card imported), then the same browser signed in (saves on the server, a browser state moved under the serial, a new state saved there, a server card chosen, a browser card copied with its bytes); the visitor suite (CUE/CHD/PBP/zip, covers in the list, a room, the guest's cards), room settings, direct inputs, and Firefox (its PS2 part not run: no PS2 game on the test machine).

## D200. PS2 memory cards: a save directory's size is in its parent's entry

Every PS2 card a game had saved to read as damaged ("a directory's size"), on the memory cards page and when copying or moving saves. The card parser (D193) took a directory's number of entries from its "." entry. That is where the root keeps it, but in a save's directory the console's card driver leaves "." at 0 and keeps the number in the directory's entry in the root. The parser's own test cards were written the parser's way, so the tests passed.

- **Reading.** A save directory's size comes from its entry in the root; its "." only when that entry gives fewer than 2 (cards written by Texel's earlier copies, which set both).
- **Writing.** A copied save's "." is left at 0, as the console writes it.
- **Tests.** The test cards are written the console's way now. A card written by the BIOS on the test machine (a Midnight Club 2 save) lists with its title and size.

## D201. Image builds: dependencies cached, one build per master commit

An image build took 11 to 13 minutes on GitHub's runners, twice for each push to master (CI's docker job and Release's, side by side). Nothing carried over: a runner's BuildKit starts empty, the `gha` cache keeps layers only (not `--mount=type=cache` folders), and every Rust step came after `COPY crates`. A clean build's work, in CPU seconds: the server's dependencies about 285, the WebAssembly ones 65, `cargo install wasm-bindgen-cli` 130, the workspace's crates 50, and the server's fat-LTO link 68 (single-threaded); wasm-opt 4.

- **Dependencies in a layer of their own.** cargo-chef reduces the workspace to its manifests (`recipe.json`) and builds the dependencies with the same profiles, targets and flags as the real builds; that layer changes only with a manifest or Cargo.lock. The last step deletes its target directory, so the layer each commit adds holds only the binary and the wasm. The dependency layer is 1.74 GB (exported when it changes, imported by each build).
- **wasm-bindgen-cli** is installed in a layer keyed by its version alone (a stage reads it from Cargo.lock), not by every Cargo.lock change.
- **One build per master commit.** Release runs when CI completes on a push to this repository's master (`workflow_run`, checked to be a successful push from this repository: a fork's pull request from its own "master" also matches the branch filter), building the commit CI tested from CI's cached layers; `edge` and `sha-<commit>` are set by hand, as the event's context names master's latest commit. Version tags are still built on push. So `edge` is published only once CI has passed. (Since D256, one workflow does both, without `workflow_run`.)
- **Checks.** Locally with podman: a clean build (442 s on a 32-core machine), then a build after a change in the server crate, which took every layer up to the dependencies from the cache and compiled only the workspace's crates (221 s, mostly the server's link). The runners' gain shows on the next pushes. cargo-chef's version is kept up to date by Renovate (a custom manager for the Dockerfile's `ARG`).

## D202. Netplay: the input delay from real round trips, and frames let go by that take a frame's time

Rooms lagged once a remote player had a controller: much in Tekken 3, little in Crash Bandicoot. Two bugs together:

- **The input delay was always 1 frame.** Since rooms moved to the page (D46), the page sends the pings, stamped with its `performance.now()`, and the worker's session reads the replies with its own `performance.now()`, which counts from the worker's start, later: its round trips came out negative, and the delay (one-way trips in frames, plus one) fell to its floor of 1 whatever the network. With rollback, every remote input then arrived late: a correction for each one that differed from the prediction, several frames deep, which a fighting game's constant presses make constant (Crash's held directions, rare). Without rollback (and in every PS2 room), each frame waited for them: a room with a 60 ms round trip ran at 42.5 frames per second rather than 50. The pings are now stamped with `performance.timeOrigin + performance.now()` (`sharedNow`), a clock the page and its workers share.
- **A member ahead never fell back.** Rollback keeps members in step by letting a frame go by, now and then, on the one ahead of the players (D68). But a frame let go by took no time: paced by the audio queue, the next tick (4 ms later) ran it, and the queue, a frame short, had more run to fill it; paced by the timer, it ran at once. The host kept the lead the guest had when it arrived (the time its state took to reach it), so each of the guest's inputs reached it that many frames late. Now the worker counts a frame let go by as one: the timer moves on a frame, and the audio queue gets the last frame's sound again (silence would click). It happens at most once in 4 frames, only while a member is ahead.
- **Measured** in two Chromium contexts on one machine, a Tekken 3 room (both players pressing a new button every 2 to 10 frames), the guest's traffic delayed by a proxy:

  | Guest's path (each way) | Before: host | After: host | After: guest |
  |---|---|---|---|
  | 30 ms ± 10, rollback | delay 1, 38 to 46 frames replayed a second, slowest frames 27 to 31 ms | delay 3 to 4, 0 replayed, slowest 9 ms | 0.3 replayed |
  | 60 ms ± 25, rollback | | delay 4 (the cap), 17 replayed (1 or 2 frames back), slowest 17 ms | 8.5 replayed |
  | 30 ms ± 10, lockstep | 42.5 frames a second | 50 | 50 |

  A slower guest was not measured: Chromium's CPU throttling does not reach workers, where the emulator runs. What a correction costs (Node, a fast desktop core): about 3.5 ms a frame run again, so 16 ms for one 4 frames back, the same in both games.

## D203. PlayStation on WebGPU: the GPU in the drawing worker, the native resolution drawn there

With WebGPU (on by default), the PlayStation's GPU renderer ran in the emulation worker, and there was no drawing worker: the emulation worker drew every primitive at native resolution too, which deferred drawing (D89) had taken off it without WebGPU. At 1×, WebGPU was the slower way.

- **Why not just defer.** The GPU reads textures from a native VRAM of its own, which the recorder keeps up to date (an upload of what it drew, before a textured primitive reads it). Deferred, the recorder's VRAM falls behind: it has nothing to send. Only the side that draws the native VRAM can.
- **The GPU moved to the drawing worker**, which takes the canvas either way: in software it draws both VRAMs and paints the picture; on WebGPU (`Replayer.withGpu`) it draws only the native VRAM, in software, and passes the GPU renderer the commands as recorded without deferral (`Replay::for_gpu`, `take_forwarded`). That means uploads of what it drew before a textured primitive reads them, the same test as the recorder's (`reads_area`, shared). Primitives at native resolution for both VRAMs are set up again for the GPU. Copies and transfers go with the pixels the native mask kept, checked there. The GPU's native VRAM catches up before a rescale and when deferral ends. The emulation worker no longer talks to the GPU. VRAM fetches are answered as before, and what they carry goes to the GPU too, in order. Netplay rooms (no deferral) pass the recording through as it is.
- **Started early.** The drawing worker starts while the disc and the cards load, and the game starts once it is ready, on the GPU or in software (WebGPU failing there falls back to software). The drawing worker now starts with WebGPU on any number of cores. Without WebGPU, it still needs three or more.
- **Checked**: a test drawing a scene with deferral, forwarded to a software replay standing in for the GPU, against the recording without deferral, at 1× and 2× (VRAM read back, a texture from what was drawn, a masked copy and transfer). Two deliberate bugs (no upload before textures, masks ignored in transfers) make it fail. The GPU comparison example has a `DEFERRED` mode: Spyro the Dragon for 1,800 frames at 1× and 2×, and Crash Bandicoot for 2,400 at 2×, drawn on the GPU (Vulkan) the same as in software, every second. Also `check-ps1-deferred.mjs` (Spyro the Dragon, 40 s, precise geometry, 1× and 2×). In Chromium on WebGPU, Spyro the Dragon draws right at 1× and 2× and in a room with rollback; the software drawing worker is unchanged.
- **Measured** in headless Chromium on the development machine's GPU (Radeon RX 6900 XT, ANGLE on EGL), Spyro the Dragon with precise geometry, the same inputs, 20 s each, the emulation worker's time a frame:

  | | Before | After |
  |---|---|---|
  | 1× | 4.72 ms (5.21 in a second run) | 3.94 (4.16) |
  | 2× | 5.35 | 4.17 |

  WebGPU now costs no more than the software drawing worker at 1× (4.24 ms in the same run), and the "Draw with WebGPU" setting only matters for drivers that draw wrongly. In headless Chromium on Linux, ANGLE on Vulkan crashes the GPU process: WebGPU then has no adapter, in pages or in workers.

## D204. PlayStation: cheaper to run, with and without WebGPU

A pass over what the PlayStation costs a frame (our own profile, then ideas from our PS2 emulator and from DuckStation, studied, not ported). Eight ideas, in order of gain for the work; three measured no gain and were dropped (.reports/DEFERRED.md).

- **The drawing worker draws once at 1×** (without WebGPU). With deferral (D89) it drew every primitive twice, for the native VRAM and for the scaled one, the same picture at 1×. Now the two share one VRAM (`Replay`'s `shared`) until something tells them apart (a precise triangle, a rescale), when it is copied. Its time a frame: Spyro the Dragon 2.47 → 1.28 ms, Crash Bandicoot 2.71 → 1.38, Tekken 3 5.21 → 2.66, CTR 3.20 → 1.63, Gran Turismo 2 2.03 → 1.05.
- **Blocks go straight on into the next one** (`return_call_indirect`, as the IOP's since D151), where the browser has WebAssembly tail calls, while the pending cycles stay before the deadline. The slots now hold the instruction cache's state too.
- **Fewer blocks end early.** An instruction a block leaves to the interpreter no longer ends it when it only issued a load (`ONLY_LOAD`): the block takes the load in flight over, as its own loads. MFC2, CFC2, LWL and LWR are such loads; LWC2 and SWC2 go on in RAM and the scratchpad (SWC2 still checks for code it overwrites). The IOP's blocks are unchanged.
- **The SPU's interrupt is predicted.** With it on, the bus's deadline came every sample (768 cycles), so blocks that might cross it ran interpreted. Now the SPU works out the sample where a voice or the capture buffer reaches the interrupt address (walking each voice's ADPCM blocks, loops included), up to 43 samples ahead, and keeps it between samples. A test checks the interrupt never comes sooner than predicted.
- **Results no longer depend on where the catching up falls.** Predicting the interrupt moved the bus's sync points, which showed two places where results depended on them: the CD-ROM gave the SPU audio before the SPU caught up in the same tick (now the SPU ticks first), and the controller port's acknowledge counted its wait from the tick's start rather than from the transfer's end. Checked: the six games' machine state every second for 70 s, the same with the SPU syncing every sample and with the prediction. Because of the two fixes, games run differently from older builds after about 15 s (timing by a few cycles); save states still load.
- **FMVs and transfers.** The MDEC's IDCT skips zero coefficients (rounding once), chroma terms are computed once per sample in the same order, and nothing is allocated per command; tests check the transform and the colours against the plain ones. DMA to the GPU goes in bulk, and CPU to VRAM transfers are recorded a batch at a time, the dirty area once per batch.
- **WebGPU's input buffers are reused** in `ps1-gpu`'s `run()` (grown to the next power of two), rather than new buffers and a bind group for each submit.
- **Checked**: `check-ps1-compiler.mjs` (six games, 70 s, compiled and interpreted the same), `check-ps1-deferred.mjs` (Spyro the Dragon and Tekken 3, with and without precise geometry), the GPU comparison example (Spyro the Dragon and Crash Bandicoot, 1,500 frames at 2×, with and without deferral, the same on the GPU as in software), `check-ps2-compiler.mjs` (a PS2 BIOS for 30 s: the IOP shares the compiler).
- **Measured**: the six games in Node on the development machine, in parallel (one core each, so clocks are lower than alone), menus mashed for 60 s then 30 s measured, the emulation worker's time a frame (median of three), before this pass (D203 and the first item already in) and after:

  | | Before | After |
  |---|---|---|
  | Spyro the Dragon | 4.72 ms | 4.18 (−11%) |
  | Tekken 3 | 3.90 | 3.16 (−19%) |
  | CTR | 5.26 | 4.24 (−19%) |
  | Crash Bandicoot | 2.82 | 2.30 (−19%) |
  | Gran Turismo 2 | 4.25 | 4.20 (−1%) |
  | Final Fantasy VII (intro) | 1.61 | 0.88 (−45%) |

  The drawing's taking and replay measure 2–9% higher after, because the games show other scenes by then (the timing fixes): the same build with the old transfer path measures the same.

## D205. LibCrypt: the drive keeps the position before a protected sector

Spyro 2: Gateway to Glimmer (Europe) crashed when loading a save: past "The Adventure continues…", the screen stayed black. The game decrypts part of its code as each level loads, with a key LibCrypt built at boot (kept in COP0 BPC). The key was wrong, so the decrypted words were garbage, and they overwrote a jump table the game then jumped through (an address error at `f409895a`).

- **Why the key was wrong.** LibCrypt's sectors have altered subchannel Q data with a wrong checksum. A drive ignores Q data whose checksum is wrong, so GetlocP keeps reporting the last good sector's position (psx-spx, "CDROM Protection: LibCrypt"). We answered with the altered data from the SBI file (D19), which games may see as a protected sector or not, depending on how they check. Spyro 2 found 2 of its 16 checks, and Tarzan reached its menus either way.
- **Now** GetlocP reports the position of the sector before a protected one (`Disc::kept_sub_q`: the sectors the SBI file lists are skipped back over). Spyro 2's key now builds bit by bit to `0x744b`, eight 1 bits and eight 0 bits, as every LibCrypt key has (psx-spx); without the SBI file it is all zeros. The save from the report loads into Summer Forest. Tarzan, Spyro: Year of the Dragon, CTR and Crash Bash (Europe) boot to their menus with the SBI file as before. A test checks the position kept over two protected sectors in a row.
- **The headless example** takes `CARD=card.mcd`, a memory card in the first slot.

## D206. VU1's programs chained, with less code; VIF's unpacking cheaper

Measured first (2026-12-24, `.reports/PS2-ROADMAP.md`): VU1 limited Midnight Club 3 and Jak II, its worker 62% of the time in the compiled programs, with no instruction standing out (every multiply-add widens, rounds and narrows twice, by design: D161 and before). NOPs cost nothing already. So the gains are in what surrounds the arithmetic.

- **Blocks chained.** A block whose branch goes back to its own start is in a WebAssembly loop of its own, and one that falls through to the next block of its function goes on into it: neither goes through the dispatch's table any more (TabStationToo's main gain, without its timing shortcuts).
- **Less code an instruction.** A broadcast operand (x, y, z, w, Q, I) is widened to f64 once for both halves of the vector. VI registers are kept in locals within a block, as VF registers were (memory still written at once).
- **Jump tables.** A program is compiled again with at most 64 entries found at run time, not 16. Midnight Club 3's renderer jumps to more: past 16, two of its targets stopped it for the interpreter, which then ran the rest of the program, 2.5% of VU1's worker.
- **VIF's unpacking.** Elements read from the words as they come, not through a byte buffer, MODE a constant. On the EE side, with VU1 in its worker, MODE 2's row is summed by the same path (written into one scratch quadword) rather than vector by vector, which took 2–3% of the emulation worker in Midnight Club 3.
- **Checked.** Compiled programs against the interpreter on 200,000 random cases before chaining, and 200,000 with all of the above (`check-ps2-vu-fuzz.mjs`): none differ; the same state each second compiled and interpreted in Midnight Club 3 and Jak II (6 s each), and with VU1 in a worker and inline in Midnight Club 3 (8 s). The VIF's tests compare chunked unpacks, a counting VIF's included, with word-by-word ones.
- **VU1's time a frame** (milliseconds, means of two runs, zeus, headless, before → after): Midnight Club 3 21.9 → 19.9 in Chromium, 24.9 → 22.6 in Firefox; Jak II 18.2 → 17.0 and 20.7 → 20.4; San Andreas 6.8 → 6.3 in Firefox; Kya 12.6 → 12.4 and 14.4 → 14.0. Frames a second rose by 1–3% only (Midnight Club 3 41.7 → 42.2, Jak II 44.7 → 45.9 in Chromium): VU1 now waits for the emulation worker, 17% of its time in Midnight Club 3, and the EE's side sets the pace.

## D207. The IOP's slices end where a jump lands

Measured (Jak X, 6 s, counters since removed): 21% of the IOP's instructions ran in the interpreter, nearly all at the slices' edges. A slice (64 IOP instructions) ended in the middle of a compiled block; the next slice then began mid-block, where the compiler only starts blocks at places a jump lands (D155), and the interpreter ran on to the next jump. The slice's first instruction was interpreted too, always (for its interrupt and the kernel's idle loop). D166 removed the same for the EE.

- **The rule.** As the EE's: a slice ends where a jump lands, the first at its budget or after, 16 instructions later at most. What ran too many comes off the next slice (the IOP's budget, already saved with the machine). The part before a timer's interrupt (D175) stays exact. 32 instead of 16 gained nothing.
- **Compiled code** keeps the last instruction's address as the interpreter does, and says whether its way out is a landing; chained blocks stop there once past the budget, and the next slice starts with a block. The slice's first instruction is compiled too when it can neither take an interrupt nor reach the idle loop.
- **Waits skipped** (`iop_wait`): their passes end their slices where running them would, from the landings of the first pass (each pass follows the same instructions, a table gives the instructions from each place to the next landing), and the budget they leave is the machine's when the wait ends. Looking for the landing instruction by instruction cost Midnight Club 3 2% (its sound thread waits most of the time).
- **Checked.** Compiled against interpreted in WebAssembly: the same state each second in 27 games, 5 seconds each, and in Midnight Club 3 from a second state (its sound thread's wait); the PlayStation's compiler, which shares the code, in Spyro the Dragon and Spyro 2 (30 s each). Waits skipped against run, natively: the same in all 55 states, 3 seconds each. Saved, loaded and run on: the same in 3 games. The BIOS booted alone for 20 s: the same. The waits' tests (`iop_wait`), which compare skipped and run byte for byte.
- **In the compiler's counts** (Jak X, 6 s): the IOP's instructions in compiled blocks from 164 to 190 million, its runs from 11.5 to 7.1 million.
- **Frames a second** (means of two runs, zeus, headless, before → after), Chromium / Firefox: Jak X 46.6 → 52.5 (+12.4%) / 38.7 → 42.3 (+9.4%); Jak II 45.7 → 47.0 / 39.4 → 40.2; Kya 52.3 → 54.2 / 46.1 → 47.0; San Andreas, Grooverider, Nightfire, R-Type Final and Midnight Club 3 within 1.5%.

## D208. A skipped wait's passes take no interrupt when run again

Since D185, an instruction turning interrupts on (ERET, EI, MTC0 to Status) takes a pending one at once. Passes of a wait may do so (kernel calls). When a line rose during a skipped wait, `Ee::settle` ran the last passes again up to now, and their ERET read the lines as they were now: the interrupt was taken in the past, before it was raised, and the passes stopped there. R-Type Final, Batman: Vengeance and MX vs ATV went otherwise with waits skipped than run, from their first frames (found by comparing the two, then bisecting to D185's commit).

- **Fix.** Passes run again take no interrupt: they saw the lines as the wait did, and a pass that took one would not have been a wait's. The interrupt is taken after, at the first instruction turning interrupts on, as when run.
- **Checked.** A test: a loop turning interrupts on for an instruction each pass, storing Count, a line raised between slices (the interrupt was taken 6 handler rounds early). Waits skipped against run, natively: the same in all 55 states, 3 seconds each (3 of them differed before); compiled against interpreted in WebAssembly in the 3 games.

## D209. The EE's blocks go on while a wait is looked for

Counted (a build with counters): the EE is looked at for a wait in 13% of Nightfire's slices, but those slices made 47% of its block calls (Jak X 59%, San Andreas 60%). While looking, every block came back to `Ee::run` at its jump, for `looked` to see where the EE went: about 51 calls a slice, against 8 otherwise.

- **Now.** Only the first place a jump lands, the look's anchor, needs `Ee::run`; after it, only coming back there. Once the anchor is known, blocks go on into one another as usual, and the anchor's block is kept out of the dispatch cache while the look lasts, so that a block jumping there comes back. No check is added to the blocks: the way blocks go on is unchanged.
- **The same results:** where waits are found changes only how much is skipped, never the machine (skipped and run give the same, D145).
- **Checked.** Compiled (waits skipped) against interpreted in WebAssembly: the same state each second in 27 games, 5 seconds each.
- **Block calls** in 6 s, before → after (Node): Nightfire 57.6 → 34.4 million, Jak X 14.2 → 6.4, Kya 7.1 → 3.2, Midnight Club 3 23.3 → 8.3. Frames a second in Node: Nightfire +4.7%, Kya +3%, Midnight Club 3 +3%, Jak X +1.5%.
- **Frames a second** (means of two runs, zeus, headless, before → after), Chromium / Firefox: Nightfire 45.6 → 48.5 (+6.4%) / 38.2 → 40.5 (+5.8%); Midnight Club 3 41.6 → 44.2 (+6.1%) / 36.3 → 37.5 (+3.3%); Grooverider +4.9% / +4.6%; R-Type Final +3.7% / +3.7%; San Andreas +2.8% / +3.6%; Jak X 52.0 → 53.5 / 42.3 → 43.5 (+2.7%); Kya +1.8% / +0.3%; Jak II +1.2% / +0.6%.

## D210. QFSRV compiled; stores beside compiled code compiled

Counted (a build with counters, 4 s of each game): inside compiled blocks, the instructions still handed to the interpreter one by one (`exec`) were, in Nightfire, QFSRV 7.6 million and MTSAB 3.9 million (unaligned copies), SQ to the kernel's save area 8.8 million, the kernel's interrupt path (MTC0, MFC0, ERET, SYSCALL: they end blocks anyway), and the hardware registers' loads and stores (the interpreter's by design). In Jak X: QFSRV 4.4 million, SB and SD to RAM 2.9 million.

- **QFSRV** (rs:rt shifted right by SA bytes) is two `i8x16.swizzle`s: byte j from rt's j + SA, else rs's j + SA − 16 (a swizzle's lanes out of range give 0), ORed. MTSAB and MTSAH set SA in compiled code too.
- **Stores into a page with compiled code** went to the interpreter: a store may overwrite code, which only the bus's writes notice (`Bus::watched`, by lines of 64 bytes). The kernel keeps its save area in pages with its own code; Jak's GOAL heap mixes code and data. Such a page's write entry stays 0, so the fast way is unchanged; on the other side of the test, before the interpreter, the store calls a helper in its module (`direct::helper`, function 0, not exported), which looks the page up in a bitmap of writable pages with code and the line in a mirror of the bus's lines: without code, it gives the entry and a second copy of the store runs; with code, the interpreter writes as before. The mirror is set whenever a line gets code (before any block from it runs) and cleared after the bus's line is: it may say "code" where there is none any more (a store goes to the interpreter for nothing), never the reverse. A state loaded starts a new compiler, and with it a new mirror. The aligned stores do this (SB to SQ, SWC1, SQC2); SDL, SDR, SWL and SWR keep the interpreter in such pages.
- **First tried**, and measured against: the check inline, the write entry of such pages flagged by its lowest bit (every store paid for a test: San Andreas −1.9% / −2.1%, Midnight Club 3 −2.6% / −1.7%); then the helper called before the fast way's test, in blocks and `br_if`s rather than `if` and `else`: Chromium as before, but Firefox −2.5% to −3.4% in San Andreas, Midnight Club 3 and Kya, three runs out of three (QFSRV alone: none). Firefox compiles `if`/`else` better here; the fast way is now the same instructions as before.
- **Checked.** The compiler's fuzz (`EeFuzz`, compiled blocks against the interpreter on random registers), with MTSAB, MTSAH and QFSRV added and SA random: 0 of 200,000 cases differ. The direct table's test, with the bitmap and the mirror; modules with the helper pass the validator. Compiled against interpreted in WebAssembly: the same state each second in 31 games, 5 seconds each (any store that missed code it overwrote would run stale code).
- **In Node** (6 s): Nightfire 36.5 → 39.2 frames a second, Jak X 39.9 → 40.8.
- **Frames a second** (Chromium / Firefox, 2 rounds, against D209; with D211): Nightfire 47.5 → 54.1 (+13.9%) / 40.5 → 44.4 (+9.8%), R-Type Final +12.3% / +7.4%, Jak X 53.0 → 58.2 (+10.0%) / 43.3 → 45.2 (+4.5%); San Andreas, Midnight Club 3, Jak II, Kya and Grooverider within ±2%.

## D211. The IPU's IDCT and colour conversion, vectorised, to the bit

The IPU took 10–12% of the emulation worker where a movie or a streamed texture plays (Jak X, Nightfire). Its IDCT is the standard's definition in double precision (exact, so the output is any correct decoder's), written term by term with iterators and `f64::round`, a library call in WebAssembly.

- **The IDCT** now computes 8 outputs at a time (rows, then columns), so the compiler vectorises it; each output still adds its terms in the definition's order, so the sums are the same to the bit. Zero coefficients are left out as rows of zeros were (adding a zero changes no sum but the sign of a zero, which rounding loses). The rounding (half away from zero) is done with `trunc`, one instruction, exactly: s − trunc(s) is exact for sums this small.
- **The colour conversion** (`csc`) works a row of 16 pixels at a time, without branches (the thresholds by the largest of R, G and B, as "all three below" is).
- **Checked.** 200,000 random blocks (sparse and dense, small and large coefficients, both clamps) against the definition as it was written: the same, to the bit; rounding at halves and next to them. 20,000 random macroblocks and thresholds against the per-pixel conversion, both formats, with and without dither: the same bytes. Compiled against interpreted in 31 games (Jak X and Nightfire decode in their states): the same.
- **In Node** (8 s, twice): Jak X 43.8 → 44.6 and 44.0 → 44.6 frames a second; Nightfire 43.2 → 43.4 and 41.9 → 44.1.

## D212. MTC0 to Status, EPC and ErrorEPC compiled: the kernel's calls in fewer blocks

Counting Nightfire's system calls (the boot example, `SYSCALLS=1`): about 700,000 a second, from a thread-level polling loop (.reports/DEFERRED.md); 35% of its EE instructions are the kernel's. A call goes through the vector, then MTC0 Status, MTC0 EPC, the handler, MTC0 EPC, MTC0 Status and ERET; every MTC0 ended its block, so a call took about seven blocks, each started from `Ee::run` or the dispatch cache.

- **EPC and ErrorEPC** are plain registers: MTC0 to them is a store, and the block goes on.
- **Status** is stored directly, the block going on, unless the write turns interrupts on (one pending is taken at once, before the next instruction, as `Ee::cop0_op` does), changes EIE or ERL (ERL changes the mapping the block's memory accesses follow; EIE is logged), or the performance counters count (they count by mode, the time before the write in the old one: Spyro: Enter the Dragonfly). Then the interpreter runs it and the block ends after it, as all of them did. The kernel's two writes in a call do none of that: the first clears IE, EXL and the mode (interrupts stay off), the second sets IE, EXL and user mode (EXL keeps them off until ERET).
- Skipping `flush_ticks` on the fast way changes nothing seen: it brings Count and the performance counters up to date, which the next COP0 instruction, Count read or slice end does, and interrupts are only taken where the interpreter would take them.
- No MTC0 goes into a delay slot (as before: `slot_stops`).
- **Checked.** Compiled against interpreted: 31 games, 5 s each; Spyro: Enter the Dragonfly 10 s (a new state at 40 s from boot); the BIOS's boot, 20 s. Save and load in 3 games. A test of what ends a block.
- **Frames a second** (Chromium / Firefox, 2 rounds, against D211): Nightfire 54.5 → 59.1 (+8.3%) / 44.6 → 48.2 (+8.1%), Jak X +2.2% / +1.8%, R-Type Final +2.4% / +1.4%; San Andreas, Midnight Club 3, Jak II, Kya and Grooverider within ±2%.

## D213. Integer divides compiled

Counted after D212 (4 s each): blocks still handed DIVU 800,000 times to the interpreter in Nightfire (its audio timing, D212's loop), DIVU1 400,000, DIV 155,000; R-Type Final 240,000 DIVs. The compiler had the FPU's divides only.

- **DIV, DIVU, DIV1 and DIVU1** compile to WebAssembly's divide and remainder, without branches: where WebAssembly would trap (by zero, and i32::MIN by −1) the divisor is made 1, which gives MIN by −1's results (MIN, 0) as the console does, and by zero `select` puts in the console's (quotient 1 for a negative dividend, else all ones, signed; all ones, unsigned; remainder the dividend), as `div_signed` and `div_unsigned`.
- **Checked.** The compiler's fuzz with the four added (its registers hold zeros, 0x80000000 and all ones often): 0 of 200,000 differ. Compiled against interpreted in 31 games, 5 s each.
- **Frames a second** (Chromium / Firefox, 2 rounds, against D212): Nightfire +1.0% / +0.6%, Jak X +1.0% / −0.4%, the others within ±1.2%: within noise, kept as correct and no dearer.

## D214. MFC0 from Cause compiled

The kernel's exception vector reads Cause first: one MFC0 a system call or interrupt, 700,000 a second in Nightfire, each through the interpreter (2.8 million in 4 s, as many as ERET and SYSCALL). The interpreter brings Count up to date before any COP0 instruction (`flush_ticks`), which raises IP7 in Cause when Count reaches Compare; so compiled code did not read Cause.

- Now it does, when ticking would change nothing in Cause: Compare − Count − 1 is at least the cycles owed (`unticked`, and the instructions the blocks called since `block_left` ran past `counted`, as `helpers::exec` counts them), and the performance counters do not count (ticking moves them, by the mode). Else the interpreter reads it, as before. Count itself is left owed, as compiled code leaves it everywhere else.
- **Checked.** The compiler's fuzz, with MFC0 from Cause added, Compare 0 to 47 cycles past Count, cycles owed at the start, the counters counting in a quarter of the cases, and Cause and Count compared after ticking both machines (the harness now counts a block's instructions as `call_block` does): 0 of 200,000 differ. Compiled against interpreted in 31 games, 5 s each.
- **Frames a second** (Chromium / Firefox, 2 rounds, against D213): Nightfire 60.1 → 60.8 (+1.0%) / 48.9 → 49.5 (+1.2%), Jak X +1.2% / +0.5%; R-Type Final, Kya and San Andreas within ±0.7%.

## D215. Jumps within a compiled block stay in it

Profiled after D214: the emulation worker limits Midnight Club 3 (43% of it the EE's compiled blocks; VU1's worker 85–90% busy, waiting for it). A fifth of MC3's instructions are one case-blind string compare (a linked list of names searched by `strcasecmp`): about 20 instructions a character, through four compiled blocks, each change a look in the dispatch cache and a tail call to another module.

- A block is a run of the page's code with exits at taken branches (D49). Now a branch or J whose target is one of the block's own instructions (not a delay slot) goes there within the block's function: a `loop` for jumps back, a `block` for jumps forward. Where WebAssembly's nesting cannot hold both (a forward jump from before a loop into it), that jump leaves the block as before.
- It stays in the block when `go_on` would have gone on with a block there: the slice goes on (more than `EXTRA` left) and no wait is looked for there (`Ee::fence`: every jump leaves while a wait's anchor is unknown, those to the anchor once it is, as with `Ee::chain`). What ran is counted at each target, so the instructions left, Count and `exec`'s accounting are as with a block starting there; registers held in locals are forgotten there.
- **Checked.** The compiler's fuzz with BEQ, BNE, BLEZ, BGTZ and their likely forms jumping up to 12 words back or 8 forward, counters, slices of 1 to 200 instructions in a third of the cases, and the fence set in a quarter: 0 of 200,000 differ (with the count at targets left out on purpose, 24% differ). Every target layout of 3,000 random blocks nests and validates. Compiled against interpreted: 32 games, 5 s each; Spyro: Enter the Dragonfly 10 s; the BIOS's boot, 20 s. Save and load in 3 games.
- **Frames a second** (Chromium / Firefox, 2 rounds, against D214): Jak X 58.9 → 62.1 (+5.5%) / 46.1 → 48.9 (+5.9%), Nightfire 60.9 → 63.7 (+4.5%) / 49.3 → 51.5 (+4.3%), Midnight Club 3 43.8 → 45.7 (+4.5%) / 37.8 → 38.6 (+2.1%), R-Type Final +1.9% / +3.1%, San Andreas +1.0% / +2.1%, Jak II +1.0% / +1.6%, Kya −0.2% / +1.1%.

## D216. EE instructions take the cycles PCSX2 counts, rounded

Five SingStar discs (Cantautori Italiani, Pop Hits 3 and 4, Singalong with Disney, Take That) went blank a frame after ✕ on the converter screen: a TLB miss on a null pointer, then the kernel's debugger loop. On Take That, ✕ makes the outer loop wait for a vertical blank; the menu loop (0x100B78) is then entered right after one, its frame wait skipped (the vblank handler had closed its gate, [0x3721C4]), and it runs unpaced until the next vblank, adding GIF packets to a 1 MB buffer it sends only then. At one cycle an instruction, 3,074 passes of about 1,860 instructions fit in that frame: past the buffer's ~2,900, its packets overwrote a heap object, whose pointer the next pass followed.

- **Now** an EE instruction takes `ee::cost` cycles: 2 for a load or a store (LB to SD, LQ, SQ, LWC1, SWC1, LQC2, SQC2), 14 for DIV, DIVU, DIV1 and DIVU1, 1 for the rest. PCSX2's EE counts in eighths: 14 for loads and stores, 9 for most others, 11 for branches, 14 cycles for a division; rounded, the pass costs 1.33 cycles an instruction against PCSX2's 1.35. About 2,300 passes fit in the frame, and the buffer holds.
- Time is counted in cycles throughout: the slices (`Ee::run`; what an instruction takes beyond the slice goes to `debt`), the compiler (`ran`, each segment's need and `first` are cycle sums; `exec` is told the cycles left), and the waits (D145: a pass has a `time` in cycles beside its steps; its landings are times; `settle` may end past its time, the rest taken off the next slice).
- **Checked.** All six discs that turned white (Kent passed already) reach the memory-card screen, as the 33 others do. The compiler's fuzz, with loads, stores, divisions, branches within the block and slices of 1 to 200 cycles: 0 of 30,000 differ (compiled loads counted one cycle on purpose: 173 of 3,000 differ). Compiled against interpreted, 32 games, 5 s each: the same. texel-ps2's tests, with one for the costs.
- **What it changes.** Games get fewer EE instructions a second, as on PCSX2. Over 10 s from their states, Jak II, San Andreas, Kya, Jak X, Nightfire and R-Type Final draw exactly what they drew; Midnight Club 3, limited by its EE, draws 22% less (its own frame rate lower).
- **Frames a second** (Chromium / Firefox, 2 rounds, against D215): Midnight Club 3 45.5 → 52.6 (+15.6%) / 38.8 → 45.5 (+17.1%), R-Type Final +11.9% / +12.6%, Nightfire +6.5% / +7.8%, Jak X +3.3% / +3.9%, Kya −1.8% / −1.1%, Jak II −1.7% / −2.8%, San Andreas −2.4% / −2.1%. The gains are less EE work for the same frames (Midnight Club 3's partly fewer frames of its own); the small losses (about 2%) are the cycle counting's cost or noise.

## D217. The EE's multiplies, MMI operations and FPU divisions take PCSX2's cycles too

D216 gave loads, stores and integer divisions PCSX2's costs and left the rest at one cycle. PCSX2 also weighs the multiplies and MMI's operations, and the FPU's multiplies, divisions and square roots; those left at one cycle ran code using them faster than PCSX2 does (vector maths on the EE, MMI copies).

- **Now** `ee::cost` follows PCSX2's table, rounded to cycles: 2 for MULT, MULTU, MADD, MADDU and their pipeline 1 forms (16 eighths), and for MMI's parallel operations (PLZCW, the shifts, MMI0 to MMI3's adds, packs, compares and copies: 14 eighths); 3 for MMI's multiplies and for PMFHI and PMFLO (24); 22 for PDIVW, PDIVUW and PDIVBW; 4 for the FPU's MUL.S, MULA.S, MADD.S, MSUB.S, MADDA.S and MSUBA.S; 6 for DIV.S and SQRT.S; 8 for RSQRT.S. What is not an instruction stays at one. The interpreter, the compiler and the waits count with the same function, as since D216; the waits' settling may now end up to 22 cycles past its time (`MAX_COST`).
- **Not modelled**, by either: the console's cache misses, write-back buffer and uncached reads (DEFERRED).
- **Checked.** texel-ps2's tests (the costs' test extended to MULT, PADDW, PMULTW, PDIVW, MUL.S, SQRT.S, RSQRT.S, ADD.S and MFHI1). The compiler's fuzz, with MULT, MULTU, PMULTW, PDIVW, PMFHI and PADDW added: 0 of 16,000 differ. Compiled against interpreted, 32 games, 5 s each: the same. ps2autotests: 51 of 55, as before. The six SingStar discs D216 fixed: still to their memory-card screens. Over 10 s from their states, San Andreas, Jak X, Kya, Nightfire and R-Type Final draw exactly what they drew with D216; Midnight Club 3 0.5% less, Jak II 0.1% less.
- **Frames a second** (Chromium / Firefox, 2 rounds, against D216): within noise, −1.7% to +3.6%: R-Type Final +3.6% / +1.7%, Jak X +1.4% / +2.8%, Nightfire −0.1% / +0.3%, Midnight Club 3 +0.0% / −0.3%, Jak II −0.7% / −0.8%, Kya −1.7% / +0.4%, San Andreas −1.4% / −0.3%. The aim was timing as PCSX2's, not speed.

## D218. Tried and reverted: VU loops sanitizing their read-only registers once

A compiled VU block sanitizes each VF operand (the largest exponent to ±max, denormals to ±0) at its first use in the block, again in every block and every pass of a loop. Tried: a group's loops (strongly connected blocks) sanitize the registers they read but never write once, on entering the loop, and keep them in locals. It found Jak II's two main loops (7 registers each), Midnight Club 3's busiest program and a dozen loops in Kya, and changed no result (VU fuzz: 0 of 80,000 differ; compiled against interpreted VU1 from four games' states, the same).

- **Reverted** because it gained nothing: VU1's busy time a frame in Jak II 17.3 → 17.8 ms, frames a second within 1% in every game measured (Chromium and Firefox, 2 rounds), for about 400 more lines in the VU compiler. The sanitizing is evidently a small part of a loop's pass. The change is in the history: commit 89c15f9 reverts it.

## D219. GS dumps: PCSX2's replayed in our GS, ours written for PCSX2

A picture that differs from PCSX2's could come from the GS or from anything feeding it. A GS dump answers that: the GS's state and memory at a frame's start, then everything sent to it.

- **`gsdump` (example)** replays an uncompressed PCSX2 dump (state version 9; PCSX2's Shift+F8 with compression off) in our GS: one PPM a vertical blank, the dump's own screenshot beside them. Our GS keeps memory in the console's swizzled layout, so PCSX2's memory loads as it is. Options for study: each primitive's frame and depth (`DRAWS`), the commands (`CMDS`), a palette (`CLUT`, `PALETTE`), the transfers (`TRANSFERS`).
- **`boot` with `GSDUMP=file.gs`** writes our own dump in PCSX2's format: the GS's state at the start, every GIF quadword by path (split at tags, as PCSX2 needs), the privileged registers at each vertical blank. PCSX2 replays it.
- **Why both.** If our GS draws PCSX2's dump right but PCSX2 draws ours wrong, the fault is before the GS (D220 found so); if both draw the same, it is in our GS.
- Not in the browser build: the recording costs nothing unless `Gs::dump` is set.

## D220. A path 3 mask a VIF1 list left on holds from the next frame

TOCA Race Driver 3's races had a sepia sky and olive grass. PCSX2 replaying our GS dump drew the same; our GS replaying PCSX2's drew them right (D219), so the GS was not at fault. The palettes were: every frame, the game's last two VIF1 lists end with MSKPATH3 set; after the vertical blank the GIF DMA starts the next frame's textures and palettes (16 groups), and the next VIF1 list clears and sets the mask 16 times, letting one group go between each batch of draws. Our heuristic for SSX on Tour (`path3_mask_by_dma`: a mask set by a list does not hold path 3 transfers started after that list) let all 16 go at once, so the sky was drawn with the last palette uploaded.

- **Now** the heuristic ends at the next vertical blank: a list's mask holds from the next frame, when the list is long done on the console too.
- **Checked.** TOCA Race Driver 3's frames from our dump: blue sky, green grass, the tyre walls. texel-ps2's tests. Play runs of Burnout 3, Kya, SSX on Tour and TOCA Race Driver 2 and 3 against PCSX2 references: the same as before or closer (TOCA 3's play distance is now from its races, not its fog).

## D221. VU0's programs take the EE's time when it waits for them

Ratchet & Clank (PAL) slowed to a crawl 38 s in, on its loading screen: 0.15 console seconds took 58 s, with 3.4 billion VU0 instructions. Its VU0 program loops, taking items from the EE (its loop waits on a VI register with branches alone), and ends after about 4 million instructions; we ran each at once when the EE waited for it (COP2 macro instructions), without the EE losing any time, so the game's time-paced loop started some 826 of them where the console fits about 11.

- **Now** VU0 keeps a lag: the instructions its programs ran ahead of the EE (`Vu::run`, `Vu::resume`), less the EE's cycles since (each slice). A COP2 instruction that waits for VU0 stalls the EE for the lag. PCSX2 too adds VU0's cycles to the EE's as it waits.
- **And** a VU0 program spinning in a loop of branches and NOPs pauses at once, rather than run its 4 million instructions (which would now cost the EE their time): nothing changes until the EE writes a register.
- **Checked.** From the 38.8 s state, 20 console seconds now run in 147 s (with drawing) and reach Planet Veldin's Kyzil Plateau, as PCSX2 does. texel-ps2's tests. The play test's 92 discs plus the six Ratchet & Clank discs, 5 console minutes each, against PCSX2's references: no regression; the discs that score high do so by timing and menu branches already known from the first play test, and Nightfire is closer than before (play distance 8.6, against 19.7 at the previous commit). Ratchet & Clank (PAL) now plays to Veldin in 5 console minutes, but with wrong textures (Ratchet & Clank 1 and 2 share it: DEFERRED). Found on the way, and as before the change: some frames of Kingdom Hearts' intro movie garbled (DEFERRED).

## D222. IDEC reads a macroblock's DCT type before its quantiser step

Kingdom Hearts' intro movie came out garbled in most frames: blocky stripes, colours smeared over the picture. Its pictures are decoded by one IDEC each (a whole picture's intra macroblocks, then the CSC), with DTD set: each macroblock has a DCT type bit. We read it after the quantiser step (when the type says one follows), where the manual's IDEC symbols (MBT, DT, QSC) and MPEG-2's `macroblock_modes` put it before. Each macroblock changing its quantiser then took a wrong step and a wrong DCT type. Movies whose pictures change the quantiser rarely, or that are decoded block by block with BDEC (the EE reads those symbols itself), were not affected.

- **Now** the DCT type is read first.
- **Checked.** Kingdom Hearts' intro, 30 console seconds from 200 s (750 pictures): the frames are clean. A test decoding a macroblock with and without DTD (an intra + quantiser macroblock with an AC coefficient) gets the same pixels; it fails with the old order. texel-ps2's tests.

## D223. Waits are looked for while they skip more than looking costs

Looking for the EE's waits (`ee::wait`: loops the machine can skip time over, D108 on) runs passes of the loop in the interpreter, logging what they read and write. In most games the looks find nothing and cost little; in some they cost more than everything they skip. With waits off altogether: Ratchet & Clank's levels +12%, Jak X +6.6%, Midnight Club 3 +7.8%, but Nightfire −16.8% (Chromium). Natively, over 3 console seconds: Nightfire skips 590 million cycles for 1.6 million logged steps (375 cycles a step); Ratchet & Clank skips 149 million for 5.8 million (26 a step: its waits last a moment, 1,100 a second); Jak X, Midnight Club 3 and Jak II skip next to nothing for 1.6, 9.2 and 2 million steps, their looks landing on loops that are not waits.

- **Now** an account keeps the cycles skipped less 128 cycles a step looked or settled (an interpreted, logged step against compiled code), at most 2²⁴ either way, full at first. While it is spent, the next look waits 4,096 slices (about 7 ms): a wait that comes is found later, and if it skips enough, looks are frequent again. Skipping leaves the machine as running would, so only the time spent changes.
- **And** the IPU is only run between slices when it can move on: a command under way, room for channel 4's input, output and channel 3 running. Ratchet & Clank's levels leave channel 4 running with the FIFO full between commands, or output waiting for channel 3: 260,000 calls a second that did nothing (none of 780,000 counted made progress). The same state, to the hash, after 3 console seconds.
- **Measured** (Chromium, 2 rounds, 300 frames, against the previous build): Ratchet & Clank +17.8%, Midnight Club 3 +9.4%, Jak X +7.2%, Jak II +1.3%, Nightfire −3.5%; again with 400 frames, Nightfire −1.0% and Ratchet & Clank +16.7% (natively Nightfire skips the same cycles in the same steps as before). Firefox (measured later the same day, 2 rounds, 200 frames, D221 against D225, so D222–D225 together): Ratchet & Clank +15.7%, Midnight Club 3 +10.0%, Nightfire +3.7%, Jak and Daxter +2.5%, Jak X +1.5%, Jak II the same. Logged steps over 3 console seconds: Ratchet & Clank 5.8 million → 363,000, Jak X 1.6 million → 59,000, Midnight Club 3 9.2 million → 180,000, Jak II 2 million → 24,000, Nightfire 1.58 million either way.

## D224. GS readbacks: local to host transfers reach memory

A local to host transfer (TRXDIR 1) sends a rectangle of GS memory back through VIF1's FIFO, which DMA channel 1 then reads towards memory (CHCR DIR 0), or the EE at 0x10005000. We had none: channel 1 towards memory completed at once, writing nothing. Ratchet & Clank's pause menu captures the screen so (56 CT32 strips of 64×64 into 0x520000) and redraws the capture behind the menu every frame; with nothing written, its state machine (at 0x1BA070) stuck at its second state, and the capture buffer held stale data. Going Commando's main menu (and the PAL Ratchet & Clank 2's) renders its 3D tunnel, reads it back into 0x540000 (52 CT24 strips) and uploads that as the backdrop: we showed whatever the buffer held before (the title movie's last frame, a WAD block), as noise.

- **Now** TRXDIR 1 packs the source rectangle as the GS sends it (`Gs::local_to_host`: 32-bit pixels a word each, 24-bit ones 3 bytes, 16-bit a halfword, 8-bit a byte, 4-bit a nibble, the low first, the last quadword padded with zeros), and channel 1 towards memory and EE reads of VIF1's FIFO take it.
- **In software rendering only.** With the GPU's rendering, GS memory is the GPU's, and reading it back needs a synchronous GPU readback (the GS worker's, behind `Atomics.wait`): memory then stays as before, so those two menus keep their wrong backdrops there (DEFERRED.md); since done, D226). Not in save states: games wait for their readback's DMA within a frame.
- **Checked.** Ratchet & Clank's pause state machine now goes through PCSX2's states (0x14…), and the capture buffer holds the screen. Going Commando's menu shows the tunnel (from the state just after the menu press; the committed build shows noise from it, and the build without D222's IDEC change the tunnel). A test reads back 4×1 pixels as CT32 and CT24. texel-ps2's tests.

## D225. An XGKICK's packet goes when the next instruction ends

The PAL Ratchet & Clank drew Ratchet green, skies as noise, ships garbled. The game's sprite program (VU1, at 0x14) builds a chain of one-loop GIF packets, then ends with XGKICK on its E bit and, in the delay slot, an ISW that writes 0x8001 into the last tag's NLOOP: its EOP bit. On the console the GIF reads VU1's memory as it sends, still on the first packets when that store lands. We sent the whole packet at the XGKICK, found no EOP, and sent 4,096 quadwords of VU1's memory to the GS as register writes: among them TRXPOS (DSAX 947 or 1891), which the game's texture uploads (BITBLTBUF, TRXREG, TRXDIR, never TRXPOS) then inherited, landing at the wrong place. Ratchet's palette was right all along.

- **Now** an XGKICK's packet waits (`Vu::kick_on`): a kick pending when an instruction starts is sent when it ends, and at the program's end; a second XGKICK sends the first's first. The compiled code calls the interpreter for XGKICK as before, then sends it after the next instruction in its block; when an XGKICK ends a block (a delay slot), after the first instruction of whichever block runs next, if one is pending. PCSX2 also lets XGKICK's transfer run on beside the program.
- **And** the gsdump example read PCSX2's state with the vertex's UV and FOG as 8 bytes each, where `GSVertex` keeps 4 (and the GIF paths' registers as 2 bytes, where they are 4, so the sizes still matched): the dumps' memory loaded 8 bytes off, and every palette loaded from it was shifted by 2 entries. That made PCSX2's own dumps look wrong in our GS (D219's study of Ratchet's palette followed it). Fixed in gsdump and in boot's GSDUMP writer.
- **Checked.** Ratchet & Clank (PAL), 40 console seconds from 64 s: Ratchet yellow, the sky, the ship and the HUD as PCSX2 draws them; no TRXPOS write but the game's own. Our GS replaying PCSX2's dump of the weapons menu: Ratchet as PCSX2 draws him. A test where the instruction after an XGKICK sets the EOP bit; the compiler's output valid with an XGKICK in a block and in a delay slot. texel-ps2's tests. The play test's 138 discs, 150 console seconds each, with a build counting the XGKICKs whose packet changes between the old moment and the new one: only the PAL Ratchet & Clank's sprite program (8,949 of 7.2 million kicks); the menus' distances to PCSX2's references as before up to 150 s; the six Ratchet & Clank discs within a few points of PCSX2 throughout. frontend/scripts/check-ps2-vu.mjs on Jak II from 40 s: compiled and interpreted VU1 the same (the PAL Ratchet & Clank's loading stretch differs as it did before, DEFERRED).

## D226. GS readbacks with the GPU's rendering

D224's readbacks worked in software rendering only: with the GPU's, GS memory is in the GS worker's textures, while the EE needs the data in the middle of its slice. Going Commando's menu, the PAL Ratchet & Clank 2's and Ratchet & Clank's pause menu capture kept their wrong backdrops in browsers.

- **Now** the side that runs the EE follows the transfer's registers itself, and when channel 1 towards memory (or the EE at 0x10005000) wants the data, it sends the frame so far, then waits (`Atomics.wait`) while the GS worker draws it and copies its 4 MB of memory into a shared buffer. The rectangle is packed from that copy (`Gs::pack_download`).
- **One copy for all the strips.** A capture is some 50 transfers. The copy serves until something may have written GS memory: a draw, an upload, a VU1 program started (`Gif::memory_unchanged`, `Vu1Queue::path2`). Going Commando's menu went from 52 copies a frame, about 10 ms each, to one of 14 ms.
- **When the GS worker does not answer** within 5 seconds, readbacks stop and the page says so; memory then stays as before.
- **Not with the GS in the emulation worker** (browsers with fewer than 4 cores), nor without cross-origin isolation: nothing can wait there (DEFERRED.md).
- **Checked** in Chromium: Going Commando's menu shows its tunnel, and noise with readbacks turned off. 56 states of other games, 240 frames each: none asks for a readback, their screenshots looked through. A test reads back from a GS elsewhere.

## D227. VU0 and the EE wait for each other in compiled code as in interpreted

The PAL Ratchet & Clank's loading screen differed between compiled and interpreted VU1: 2.1 million VU1 instructions a console second against 107 million. Neither VU1 nor its compiler was at fault; the EE and VU0 passed the time wrongly, in two ways.

- **Compiled VU0 did not pause when it only waits.** The interpreter pauses a program looping on branches and NOPs until the EE writes to it (D221). Compiled, it ran its 4 million instructions first, and the EE then stalled for them all. Now a compiled loop that only waits returns at its first pass (`Ran::Spun`), and VU0 pauses the same.
- **Compiled EE code did not wait for VU0.** QMFC2, QMTC2 and VU0's macro instructions ran inline whatever VU0 was doing, and the stalls the interpreter counted were not taken off the slice. Now they run inline when VU0 is neither paused nor ahead (`Vu::apart`, one load; checks known to be redundant are left out), and through the interpreter otherwise, its stall charged to the block.
- **A paused VU0 program goes on compiled** (`Vu::go_on`), entering at one of its blocks, up to the slice's budget. At its true pace Ratchet & Clank's title screen otherwise spent about 38% of the time in the VU interpreter: 31 fps in Chromium, now 67 (PAL needs 50).
- **State format 15** keeps VU0's pace: how far it is ahead of the EE, and a paused program's pipeline. Both were lost with a state, so a member joining a room could wait differently from the host. Older states load with VU0 abreast of the EE.
- **The cost.** Games that lean on VU0 now wait as they should: Jak and Daxter −7.3% in Chromium and −10.8% in Firefox, Jak II −4.4% and −3.3%, Ratchet & Clank's levels +0.7% and −3.2%; Jak X, Nightfire and Midnight Club 3 within 1% (Firefox). Part of Jak's is more work done: 6.7% more primitives a frame. (Firefox measured before format 15.)
- **Checked.** The same state, compiled and interpreted, after 3 console seconds. The VUs: Ratchet & Clank, Jak and Daxter, Jak II, Kya, Nightfire, Enthusia, Midnight Club 3. The EE: Ratchet & Clank, Jak and Daxter, Nightfire with the final build; Jak II, Kya, San Andreas, Enthusia, Midnight Club 3 with one before a paused program went on compiled. VU1 in its worker and inline the same. Three-member rooms on Jak and Daxter, Jak II and Ratchet & Clank: no check different, no state asked for again (check-ps2-netplay.mjs had stopped loading, netplay.ts importing a module since; mended).

## D228. The USB controller reaches memory only with its DMA on

Burnout 3's demo of Need for Speed Underground 2 stopped on a black screen. The demo restarts the IOP; our USB controller, started by Burnout's driver, kept running through it. It followed its old lists, where the new kernel now was, and wrote over the interrupt manager's code: the IOP then ran a bad instruction and halted, and the demo waited for it forever.

- **DPCR2's bit 27** turns the USB controller's DMA on. The BIOS's DMACMAN writes 0x07777777 there each time the IOP starts, which leaves it off, and the games' USB driver sets it. `Ohci::advance` now writes and reads no memory without it.
- **Not known:** what a console's controller does meanwhile. Ours keeps counting its frames and raising their status, as before.
- **Found with** the BIOS's modules decompiled (DMACMAN's start), a log of the IOP's first fault, and a trap on the writes to the two words of the interrupt manager that had changed.
- **Checked.** The demo, started from Burnout's own launch routine by a patch in memory (not through its menus), gets to its EA intro; before, it stopped 5 seconds in. texel-ps2's tests, with one for a controller without its DMA. The USB drivers on five SingStar discs and Gran Turismo 4 set the bit (read in their code, not run).

## D229. The IOP's DMA channels stop, start and end as the BIOS has them

Three differences found by reading the BIOS's DMACMAN, INTRMAN, SIFMAN, SIFCMD and the EE kernel, decompiled, beside `iop.rs`. No game is known to have shown them.

- **A stopped SIF channel forgets its packet.** Clearing channel 9's or 10's start bit left the words still to move, and the next chain's tag was taken for them: an IOP restarted inside a transfer would have read nonsense from then on. The words SIF1 already had of the packet go too.
- **A channel switched off waits.** DPCR and DPCR2 have an enable for each channel, which only the USB controller's DMA followed (D228). A channel started while off now begins when it is switched on; the CDVD's and the SIF's also pause when it is switched off, an SPU2 transfer under way goes on. DMACEN (0x1F801578), over all the channels, is still only kept: whether every version of the modules sets it is not known.
- **An interrupt tag does not end SIF0.** Bits 30 and 31 of a tag both ended the chain. SIFMAN sets bit 30 on any block asked to interrupt, and bit 31 on the chain's last only: the blocks after the first were lost. Now bit 31 ends it, and bit 30 interrupts if DICR2's low bit for the channel asks for it.
- **SIF1 still stops at bit 30 when that interrupt is asked for**, as SIFCMD does. Its handler restarts the channel at each interrupt, whatever it is doing, and would cut the next packet. What the console does there is not known. When not asked for, SIF1 goes on.
- **Save states** keep their format.
- **Checked.** A test for each, which fail on the code before. Ten games (Nightfire, Burnout 3, Jak and Daxter, Jak II, Jak X, Kya, Midnight Club 3, R-Type Final, Ratchet & Clank, Tony Hawk's Pro Skater 4), 12 console seconds from a cold boot: states identical, byte for byte, to those of the code before. Counted in those and Grooverider, for 14 to 30 seconds: no channel started while off, no tag with bit 30 alone, no SIF packet cut. Burnout 3's demo, which restarts the IOP, still gets to its EA intro.

## D230. The SIF's control register says when SIF0 is moving data

EELOAD, starting a program with SIF0's interrupt pending, restarts channel 5 and waits for bits 12 and 13 of 0x1000F240 to be 0. Bit 13 went up at the IOP's first transfer here and stayed up, so that wait never ended.

- **The EE now reads bit 13** as 1 only while channel 5 is on and has data to take, and bit 12 as 0. The meaning is inferred from EELOAD's wait: no document found says what these bits are. The IOP's side and what is stored are unchanged, and so are save states.
- **Found with** the BIOS decompiled. No game is known to have hung there: whether the interrupt is pending depends on timing.
- **Checked.** With EELOAD's test on the interrupt patched out of the BIOS, so that it always waits, Burnout 3's demo hung in that loop before and starts now. The same ten games as D229, 12 console seconds: states identical to those of the code before.

## D231. The CD/DVD drive's interrupt and BREAK, as the BIOS's drivers expect them

From the BIOS's CDVDMAN and XCDVDMAN, decompiled, beside `cdvd.rs`.

- **Every command ends with bit 0 of the interrupt's reason**, not only reads. CDVDMAN gives a game's callback the command's reason (a seek, a pause, the table of contents...) only when that bit is set. With bit 1 alone, which is what we gave, it says 10, the power button. Bit 1 stays set too, as it was for reads.
- **BREAK drops the blocks already read.** Those DMA had not taken stayed in line, and the next read got them first.
- **Left as they were** (.reports/PS2-CDVD-DRIVER.md): reading audio sectors (N command 7) gives no data; the subchannel, the console's ID and the error bit of the N status are not emulated.
- **Checked.** A test for each. The ten games of D229, 12 console seconds: states identical or 1 to 14 bytes apart; the frames shown each second, up to 23 seconds, all the same. No game is known to have shown either fault.

## D232. The PlayStation 2 core makes no function from text

Launching a PlayStation 2 game failed in browsers with "EvalError: call to Function() blocked by CSP" since D226: `js_sys::Function::default()`, put where a link has nothing to read from, is `new Function("")`, which our Content-Security-Policy refuses.

- **The policy stays.** `'unsafe-eval'` would have allowed any script to be made from text, for an empty function never called. The link's reader is now an `Option`.
- **The build checks it** (`frontend/scripts/check-csp.sh`, at the end of `pnpm wasm`): it fails if the generated JavaScript can build a function from text.
- **Checked** in headless Chromium under the server's policy: the error before, the core starting after.

## D233. The EE waits for the rest of a VU0 program only, and more of VU0 is compiled in its blocks

D227 made the EE stall for VU0, and Jak and Daxter lost 7 to 11%. Measuring where it went showed the stalls themselves were too long.

- **VU0's lead shrinks as the EE works.** It was brought up to date at the end of a slice only, so an EE starting a program, working 30 cycles beside it and starting the next waited for the whole of the first. Now it is also brought up to date wherever the EE waits (`Ee::beside_vu0`). Jak and Daxter starts some 16,000 programs a frame: 11,900 of those starts stalled, now none does. The game's code is timed so.
- **A stall seldom ends a block.** The block goes on if what is left of its segment fits, by its own count, rather than 192 cycles: 44% of the stalls ended one.
- **A block may start right after a poll of INTC_STAT** (`Ee::resume`). Jak and Daxter polls it about 5,000 times a frame waiting for the vertical blank, and the instructions to the next jump were interpreted each time.
- **Compiled in the EE's blocks now:** VU0's NOP, MOVE, MR32, MTIR, MFIR, WAITQ, DIV, SQRT, RSQRT, the random numbers, the integer instructions, and CFC2 and CTC2 of plain registers. Still the interpreter's: those that touch VU0's memory (LQI, SQI...), and the divisions of the games with the exact divider.
- **VU programs are found by their start address in a table**, not a hash map.
- **The IPU runs without being moved** (`Bus::take_ipu`): two boxes change places. R-Type Final decodes its movies' codes one VDEC at a time, thousands a frame.
- **Tried, no gain:** COP2 instructions left to the interpreter going straight to `cop2_op`.
- **Frames a second, before and after** (zeus, headless, the best of two runs):

| | Firefox | Chromium |
| --- | --- | --- |
| Jak and Daxter | 45.5 → 49.7 | 55.9 → 61.7 |
| Jak II | 40.2 → 41.0 | 48.6 → 51.3 |
| R-Type Final (a movie) | 44.1 → 44.8 | 56.6 → 58.5 |
| Nightfire | 56.3 → 56.8 | 70.0 → 71.2 |
| Midnight Club 3 | 49.0 → 49.0 | 57.1 → 57.6 |
| Kya | 44.3 → 43.6 | 54.3 → 54.3 |

- **What limits the others in Firefox:** VU1's worker in Jak II and Midnight Club 3 (over 90% busy), the GS worker in Kya (98%), the EE's side of the movie in R-Type Final.
- **Save states** keep their format.
- **Checked.** Compiled and interpreted the same after 3 console seconds, for the EE and for the VUs: Jak and Daxter, Jak II (two states), Ratchet & Clank (two), Kya, Nightfire, R-Type Final, Midnight Club 3, Jak X. VU1 in its worker and inline the same, and three-member rooms without a difference: Jak and Daxter, Jak II, Ratchet & Clank. 27,000 random blocks with COP2 instructions, compiled and interpreted, the same (two bugs put in on purpose were found). 56 saved states, 5 console seconds, before and after: the same pictures in 54; Jak and Daxter and Jak II a little apart, as their timing changed. A test for the wait.

## D234. WebGPU switched while a game runs

"Draw with WebGPU" was a setting of the account's page, taking effect from the next game. The players' bars now have a WebGPU button: it changes what draws the running game, for that session. The setting stays, as how games start.

- **A new canvas.** A canvas has one kind of context for good: the page makes another, and shows it in the old one's place once the new renderer has drawn on it (`Player.setWebgpu`, the worker's `switchRenderer`). When WebGPU does not start, nothing changes, and the button says why.
- **PlayStation.** The new drawing worker starts while the game runs on, then takes over between two frames, from the whole native VRAM (`set_recording`). 20 to 60 ms.
- **PlayStation 2.** From software to the GPU, `setGsWorker` starts from the machine as it is. The other way, the GIF's and GS's state is read back (`readGs`) and taken here (`drawHere`), unless a frame ran or a state was loaded meanwhile: then it is read again. VU1's worker, which sends its GIF data to the GS worker itself, is replaced too. No frame runs meanwhile: the new workers load through the emulation worker, and took 3 to 4 seconds behind frames drawn in software; held, about 0.1 s (up to 1 s seen when leaving software).
- **Rooms.** What the console computes does not depend on the renderer, so each member chooses for itself, at any time. One catch on the PS2: reading the GS finishes VU1's queued work, which in Kya changes when the EE sees it (149 bytes of the machine's state, 3 frames later). So in a room the change waits for the frame where every member computes the checksum (each 120 frames), which finishes that work for all of them; after 5 s it goes ahead (a paused or very slow game), and the room's own check remains.
- **A PS2 room goes at its slowest member's pace**, and the PS2 in software is slow (Jak and Daxter 17 fps, Kya 3 in headless Chromium): the button's title says so.
- **Checked.** In the real app, served by the server with its Content-Security-Policy, in headless Chromium: Tekken 3 and Jak and Daxter, running, paused, saved after a change and loaded after another; on two cores; without WebGPU (the button fails cleanly). Rooms of two in Tekken 3 (rollback), Jak and Daxter and Kya, one then both changing: none got its state again. Save states of a PS2 changing every 5 to 9 frames against one that never does: the same bytes in Jak and Daxter, Nightfire and R-Type Final (12 to 24 changes, a state loaded and a reset between).

## D235. A PS2 save state changes nothing for the game, and gives all of it; split screen with WebGPU

Follows D234, which waited in a room for the frame of the members' checksum before changing the PS2's renderer, as finishing VU1's queued work at another frame changed Kya.

- **Why Kya changed.** VU1's work is queued until something needs it. Finishing it for a save state, a checksum or a change of renderer wrote the GS's FINISH there and then, and its interrupt reached the EE up to a frame before the next sync would have brought it. Now the work is done, but what the EE would see of it (CSR's events, SIGLBLID, the GS's and VU1's interrupts) is held until that sync (`vu1q::Held`). So a change of renderer in a room waits for nothing any more.
- **What a state left out.** Comparing a machine given a state with the one that saved it showed R-Type Final and Nightfire apart one frame later: a newcomer to their rooms drifted apart and took the state again. Lost were the sound DMA's bytes left to move and the SPU2's place in its output buffer (which times that DMA's blocks). Format 16 keeps these, what VU1's work has the EE still to see, and the rest of what can be under way between two frames (the VIFs' stalls and masks, path 3's pacing, sound memory reads, a vertical blank just raised). Older states load as before.
- **SIGNAL at the same time for everyone.** With WebGPU, VU1's data goes to the GS worker itself, and the EE learnt of a SIGNAL in DIRECT's data at once; in software, 64 slices later (`SIGNAL_LATE`). And that VU1's own programs write SIGNAL (Tony Hawk's Pro Skater 4) was known in one case and not used in the other. Members drawing differently would have drifted apart. The delay, and what is learnt, are now the same wherever VU1 runs, and saved. The first time a game's VU1 programs signal, two members drawing differently may still see it at different times, once.
- **Split screen.** The other player's half is hidden on the PS2 with WebGPU too (`present.wgsl`, as the PlayStation's).
- **Checked.** `cargo run --release -p texel-ps2 --example settle` compares, every frame, a console that settles, one given its state, and one left alone: 16 states of 10 games, at two frames each, and with VU1 on a thread as with WebGPU: the same. `check-ps2-netplay.mjs` with the third member joining away from a checksum (`THIRD=190`): Kya, R-Type Final, Nightfire and Tony Hawk's Pro Skater 4 stay in step. In headless Chromium, a console changing renderer every 9 frames against one that never does: the same in Kya, Nightfire, R-Type Final and Midnight Club 3; in Tony Hawk's Pro Skater 4, but for the pixels the two renderers draw differently. The split screen in a room of two, one member then the other in software. Speed unchanged.

## D236. The PS2's picture does not lag behind an overloaded graphics card

With WebGPU, frames went to the graphics card faster than a slow or shared one drew them, and queued up. Two causes:

- **In a room, nothing waited.** Alone, emulation waits when the GS worker is more than 2 frames behind; the lockstep path did not look. It does now (`advance`): the other members wait for this one, as for one slow to emulate.
- **Handed over is not drawn.** The GS worker counted a frame as shown once given to the card. It now also says when the card is done with it (`GsWorker.workDone`, WebGPU's `onSubmittedWorkDone`), and emulation waits past 5 frames not drawn. At 2, the card was idle at times: Kya lost 24% of its full speed, Jak and Daxter 12%; at 5, none (five games, within 1.1%).
- **A browser that tells late** would slow the game for nothing: the GS worker tries it at the start, on the idle card, and does without when the best of 4 tries takes over 8 ms. A frame counts as drawn after 1 s in any case (a card lost).
- **Measured** with a room of two in Jak and Daxter, both on one card in headless Chromium: before, the card finished a frame 9 s after it was given, half a minute into the game, and the guest's game ran out of memory; now 0.1 to 0.5 s, at the 20 to 45 fps the card manages for two.

The GPU crates' `compare` examples are now `compare-ps1` and `compare-ps2`: Cargo warned that both wrote the same file.

## D237. Resuming from full screen, keys held into the chat, and closed rooms' chat

- **A paused game says how to resume**, over its picture and so in full screen too: any key that types or plays, a gamepad button, or a click. The press that resumes does not reach the game (Start would open its own menu), nor does a gamepad button held since before the pause resume it. Escape, Tab and the function keys do not, nor typing in a field; Enter and Space on a focused button press that button.
- **A key released in a field counts as released.** One held while clicking into the chat stayed held for the game, on top of the gamepad's buttons, until pressed again. Gamepads otherwise play on while one types. Escape in the chat's field, or Enter with nothing to send, gives the keyboard back to the game.
- **A room's chat goes with it**, the unsent message too: the page kept it for the next room (the server did not).

## D238. Rollback keeps the scaled picture sharp

In a PlayStation room with rollback, above 1×, the picture flashed between sharp and blocky after corrections. Going back, and holding the scaled drawing of the frames run again (D107), both wrote whole rectangles of the native VRAM over the scaled one. What the next frames did not draw over stayed blocky: a picture drawn once (a versus screen), a menu's background, a game at 30 pictures a second, a fade (which darkens what is there). Seen with WebGPU mostly: without it, the resolution goes down to 1× by itself when a room lags, where nothing shows.

- **A correction is one step.** `Gpu::restore_vram` starts a hold and keeps the native VRAM as the scaled one shows it. When the hold ends, only the pixels that came out different are written, each a block; the others keep their detail.
- **The last frames are recorded at scale meanwhile** (`Gpu::redraw_held`), four rather than two: at 30 pictures a second, the one shown was drawn up to four frames before. They are dropped when the picture comes out (nearly) as it was: at most an eighth as many pixels different as when they started. A fade then keeps its detail, and a correction that changes nothing to see costs the renderer nothing.
- **Checked** with new modes of the comparison example (`compare-ps1`: `ROOM`, `ROLLBACK`, `HELD`, `OPENED`, `RELOAD`, `MASH`), on the GPU against software at 2×, corrections of 1, 2 and 6 frames every 12, each frame after a correction from 5,000 to 6,000: none differs in CTR, Colin McRae Rally 2.0, Crash Bash, Gran Turismo 2 and Tekken 3. Before, Crash Bash, Gran Turismo 2 and Tekken 3 did, by up to 112,260 pixels. Drawing in a room without rollback, a room opened in the middle of a game and a state loaded were right already.
- **Not the cause of every glitch**: far from the server, blocking disc reads freeze the game (.reports/DEFERRED.md).

## D239. What was read of a disc stays in the browser

A disc read not there yet stops the game for a round trip and the transfer; far from the server, Tekken 3 stood still for 2 to 3 s in every 15, and in a room each member's stop held up the others. Discs were read by ranges of a whole file, which the server gave without saying how long they could be kept.

- **Blocks with an address of their own.** `/api/games/{id}/files/{index}/blocks/{block}?v=…` serves 112 sectors, the core's chunk, to be kept for good (`immutable`): the browser's own cache then answers in about 1 ms, in later plays too, within its own limits on space. The version (the file's date and size) is in the address, as a game's id comes from its path; asked for with another version, a block is not kept. Ranges are still served.
- **Kept whoever is signed in**: no `Vary: Cookie`, as joining a room or signing in again changes the cookies and would lose everything. `private` keeps it out of shared caches. Somebody else using the same browser profile could thus read blocks already on that computer; everything else still asks the server.
- **Further ahead**: 2 blocks after a jump, then 4, then 6 while a game reads on. Always reading 6 was worse in a simulation over 12 recorded plays of 6 games: after a jump, the next read waited behind them on the line.
- **A block under way** is waited for rather than sent again in Chromium, whose cache does it; Firefox takes as long as before.
- **Not done: starting the read when the drive seeks.** The PlayStation's seek lasts 3 ms here, far less than a round trip.
- **Measured** in headless Chromium, 90 ms each way, time stopped before → after. Tekken 3 in a room with rollback, 20 s: 2.9 → 1.9 s. Alone, 15 s: 0.9 → 0.8 s, and played again 0.9 → 0. Jak and Daxter, 30 s: 14.6 → 3.7 s, and played again 7.2 → 0. In Firefox, a block read before comes back in 1 ms as well.

## D240. Reading ahead by earlier plays, and whole discs kept on request

After D239, the first time a game jumped somewhere on its disc still stopped it for a round trip. Two answers, for the server's discs:

- **The server learns what follows what** (`reads.rs`, table `disc_reads`): browsers tell it every 20 s which block their game read after which, and get the counts when a game starts. After each block, the 12 likeliest to follow are fetched ahead, following each on, down to one chance in ten; at most 4 at once, as browsers allow 6 requests to a server over HTTP/1.1. Where nothing is known, blocks are read on in order as before.
- **Kept per game and version of its files, not per player**; only signed-in users teach, anybody who may read the disc is told. A wrong count costs a useless read, no more.
- **Chosen by simulation** over 24 recorded plays of 6 PlayStation games, each predicted from the 3 others of its game: at 20 Mbit/s and 180 ms, 146 s stopped become 21 s, with less traffic (1.02 GB against 1.18 GB). Looking 24 blocks ahead made slow lines stop for up to 5 s.
- **Download disc**, a button of the player, off unless asked for, per game and browser: the disc is downloaded while playing, resumes at the next play, and is read from there. Removed by the same button (asked again on the button itself: a dialog would stop a room's game), or all at once in the settings.
- **In the browser's private storage (OPFS), in segments of 34 MB** (`disc-store.ts`), not in its cache, which is too small and forgets. A worker of its own writes them (`disc-keeper.ts`), so the game loses no time to it. A segment counts once its last byte is there, written after the rest is on the disk; an interrupted one starts over. The emulator reads them as files, which any number of tabs can. Another version of the game's files replaces the old one.
- **The game goes first**: the download starts no request while the game waits for one, and sizes its own to take about 0.4 s.
- **Measured** in headless Chromium, 90 ms each way, first plays. Tekken 3 alone, 45 s: 2.7 s stopped before learning, 0.25 s after three other plays. In a room with rollback, 20 s: none, for the host and for a guest without an account (1.9 s with D239). Jak and Daxter, 30 s: none (3.7 s), after one other play. Tekken 3's disc downloaded, interrupted, resumed and played from, in Chromium: blocks compared with the server's are the same, and the game asks the server for none. In Firefox: the same without the delay and the interruption.

## D241. PS2 saves show their picture on the memory card pages

A PS2 save's icon is a 3D model, in the file its `icon.sys` names, with lights and a background; the pages had only the PlayStation's 16×16 icons, and showed an empty box.

- **Drawn where cards are read** (`crates/cards/src/ps2icon.rs`), so by the server, and by the WebAssembly module for cards kept in a browser: in software, 96×96, a PNG in the list (2 to 9 KB, about 1 ms each). No 3D in the page, whose list may be long.
- **A still, that then moves**: as the console shows a chosen save. The still is the model from the front, as its animation starts; the page draws the turning, animated model over it (`save-icon.ts`), from models made ready where cards are read (`/api/cards/{id}/icons`, `cardIcons`), asked for once the list is seen. One WebGL canvas draws them all, only those on screen. Without WebGL, or when the system asks for less motion, the stills stay.
- **As fast as on the console**, measured in its browser running here: `speed` animation frames per frame at 50 Hz (Jak and Daxter's 129 at 0.75 loop in 3.42 s, Jak X's 13 at 0.5 in 0.52 s), and a turn in 15.7 s, the front going to the left.
- **Kanji in titles**: Shift-JIS is decoded whole, by `encoding_rs` on the server and by the browser's own decoder in the WebAssembly module (the library's tables would add 170 KB). The table by hand it replaces had stars and circles off by one.
- **Nothing in a card is trusted**: bounds are checked, and drawing gives up past a fixed amount of work. A save whose icon is missing or damaged is listed without one.
- **Checked** with seven icons of four games' discs (with and without compression, one shape or several), put on a card and opened in the console's own browser, running here: the same pictures, the same way up, on the same background. The moving icons were checked in Chromium and Firefox; without WebGL the stills stay.

## D242. The SPU2's two input volumes were swapped

007 Nightfire's cutscenes, music and gunshots were silent, its reloads not. AVOL is the volume of the external input (core 0's output, going into core 1) and BVOL that of the sound data input (auto-DMA, streamed sound), says the SPU2 manual; Texel had them the other way round since its first SPU2.

- **Who heard it.** Games that set both volumes high (Kya) hardly noticed. Those that set only the one they use lost everything core 0 makes, its streams and its 24 voices: Nightfire, but also Jak and Daxter, Jak II, Jak X and R-Type Final, silent in the scenes compared; Midnight Club 3 had a third of its level.
- **Checked.** A test, streamed sound on core 0 with each volume in turn at zero. Nightfire from a cold boot: the logos, the title, the opening scene, a rifle shot. The peak levels of seven games, 4 console seconds each, before and after. No save state changes: the registers are kept as written.
- **Its multiplayer maps** were reported to crash or stay black. They open: eight maps with two players in Chromium, one in Firefox, one with a bot, one in a room of two with a minute of play. The report came within minutes of D235 and just before D236; in the version before them, a room of two in Nightfire drifted apart at nearly every check (76 notes in some minutes) and ran at 4 to 23 frames a second at times, but did not crash here either (.reports/DEFERRED.md).
- **For tests**, the boot example takes a second controller's presses (`PRESS2`), and `SPU2=1` prints the mixer's registers and the voices' volumes.

## D243. PS1: DMA flags of any channel interrupt; the serial port keeps its registers

Colin McRae Rally and Colin McRae Rally 2.0 went black after their first screen, sound going on; Road & Track Presents: The Need for Speed stayed on the PlayStation's licence screen.

- **Colin McRae Rally.** The BIOS leaves the GPU's and the CD-ROM's DMA flags up when it starts a game (D18). We hid the flags of disabled channels, so the CD-ROM's came back as an interrupt only when the movie player enabled its channel: it took it for a sector read, decoded a frame not there yet, ran past the end of RAM and wrote over the exception handler. DICR's master flag now counts every channel's flag once the interrupts are on (bit 23), as DuckStation does: games get, and acknowledge, the old flags at startup, when nothing listens to them. A transfer leaves a flag only if both its channel and the interrupts are enabled.
- **The Need for Speed.** It reads back the serial port's speed (the link cable's port, 0x1F80105E) and divides by it: we returned 0. The mode, control and speed registers are kept as written; nothing is connected to the port. Save states have them (format 6; older ones load).
- **Checked.** The three games from power-on to a race. Twelve other games before and after, 80 s with the same buttons: ten the same in changed pictures and sound, Tekken 3 with another random opponent and CTR slightly different at the end (the interrupt at startup shifts the timing), both playing as before; Tarzan's movies (D18) still play.

## D244. The GPU's batches compare bytes, and let a pixel read itself

Need for Speed Underground 2's demo, started from Burnout 3 (Driver Details, Extras), seemed to hang once its race had loaded: with WebGPU the game was running, at 0 to 8 frames a second. Each frame took 64,000 batches (a dispatch each) and as many snapshots (D125), nearly all of one primitive.

- **What the game does.** Its picture done, it copies the red to the alpha and passes each colour through a table, page by page, in sprites of 8 or 16 pixels by 2 that read the frame buffer as an 8-bit texture; then it draws the picture onto itself in tiles, one to one. Batching compared memory by page: each sprite read the page the one before it had written.
- **Bytes.** What a primitive reads and writes now has the bytes of the words too (`Read::lanes`, `Written::lanes`): the frame buffer's mask and format tell those written; an 8-bit texel's is chosen by bit 3 of its u and bit 1 of its v. Red to alpha reads byte 0 and writes byte 3: no conflict. Two layouts writing the same pages still are one, whatever the bytes: a thread stores whole words.
- **A pixel's own.** A sprite whose pixels each read the word they draw (`is_own_word`, `is_own_pixel`: an 8-bit channel onto itself, or the frame one to one, filtered at the texels' centres) needs no snapshot and ends no batch: one thread does all of a pixel, in order.
- **A depth buffer neither tested nor written** (ALWAYS, masked) no longer counts as memory drawn into.
- **Measured** in that race, in Chromium: 63,940 to 466 batches a frame, 3.5 to 39 frames a second.
- **Checked.** GS memory after 1 and 2 seconds the same, before and after, in 57 save states; 15 other games take fewer batches (Kingdom Hearts II 2,000 to 300, Sitting Ducks 4,100 to 250). Against the software GS, the demo's differences are the same as before. In the app, from Burnout 3's menu to driving: 32 to 50 frames a second. Without WebGPU, 2 (.reports/DEFERRED.md).

## D245. Whole DVDs downloaded, and what happens when the browser has no space

D240's Download disc had only been tried with a CD. Tried with Midnight Club 3's double-layer DVD (8.5 GB) and Jak X's (4.7 GB), in Chromium and Firefox, on the server's own machine: it holds, but for lack of space.

- **Whole DVDs.** Each browser killed at a tenth of the way, started again, then the line cut for 12 s: the download resumed and the game went on. All 254 segments have the same SHA-256 as the image; played from again with the browser's cache emptied, the game asks the server for no block.
- **Firefox allows a site 10.7 GB**, one or two DVDs, until the player accepts its question about storing data; then half the drive (249 GB here). The download started while the question was on screen, failed its check, and accepting changed nothing before the next play. It now starts again once accepted (`Player.retryDisc`).
- **The button says why**: "No space for the disc", not "not downloaded" with the reason in its tooltip only. A click tries again; it used to offer to remove a disc that was not there. Where part of the disc takes up the space, it still offers to remove that.
- **Nothing kept is nothing asked for**: when no byte fitted, the wish is forgotten, rather than failing again at each play.
- **Chromium** tells pages it has 10.7 GB more than used, whatever it allows (more than that): the check before the download passes, and a write that fails ends it, as tried with lower limits set before and during a download. The game keeps streaming from the server in every case.

## D246. Direct connections say why they fail and try again; diagnostics

Two players far from the server got no direct connection, and nothing told why: a failure was final, after 15 s, and its cause was in neither the page nor the log. The servers themselves answered from the server's own network, with STUN and a login asked for on UDP, TCP and TLS; what remained (the relay refusing the login, networks blocking the ports, too slow for 15 s) could not be told apart afterwards.

- **Tried again** (`peers.ts`): 3 s after a failure, then 10, 30, 60 and every 180 s while both are in the room, at once when the network comes back; 25 s to open rather than 15. The side with the lower id starts over with a new offer. Attempts are numbered in the signalling, so that a late candidate of one does not disturb the next, and a candidate the browser refuses no longer ends the attempt. Each failure asks the server for a new TURN login (`ice`), the first one lasting 12 hours only.
- **Why** is told to both players, each from their side: "the relay refused the login" (STUN error 401 and the like), "this network blocks it" (no answer from any server), "the relay cannot be reached", "no way between the two networks", "their browser did not answer", "it broke". Both Chromium and Firefox give the TURN server's error codes.
- **The connection test** (account page): each STUN and TURN address alone, with a login of 10 minutes. The relay's test sends data from the page to itself through it (both ends allowed the relay only): a login accepted by a relay whose ports are closed would pass otherwise.
- **Diagnostics** (`diagnostics.rs`): off by default, players told. In the database, for the Diagnostics tab, 14 days; and in the log, for tools and agents that read logs, not browsers. A room is one session, its members side by side. Not merged with the activity log, which says who did what and keeps it a year.
- **Told apart from the player's side**: the server dates events by how long ago the page says they happened, computers' clocks being minutes apart. Pages keep what they could not send, and send it once the server answers again: a lost connection is what one wants to read about.
- **What is left out** is left out by the server too, whatever a page sends: fields named like logins, `token=` and the like in texts, the end of every address. The chat never reaches it.
- **Checks.** Chromium and Firefox, with a coturn in a container: the right secret, another secret, addresses nothing answers at. A room of the two playing Tekken 3 over the relay: the relay killed, both told "it broke" after 16 s, connected again 3 s after that, the game going on at full speed. Neither the chat, nor a token in a warning, nor an address in a report reached the log.

## D247. A VPN in the way of Firefox's direct connections; datagram sessions opened again

The failure D246 left unexplained: Firefox, on a computer whose VPN leads to the server but not to the relay. The connection test told it apart: every way failed there, and none did in Chromium, nor in Firefox with the VPN off.

- **Why Firefox only.** It sends STUN and TURN from the local address it reaches the page's server with: the VPN's, to which the relay's public address never answers. Chromium asks from the ordinary route's address. A page cannot choose. The cure is outside Texel: the VPN's clients get the server's public address, not the private one.
- **Said so**: "this network, or a VPN on this computer, blocks it" in rooms, and in the connection test, whose summary suggests turning the VPN off, or another browser.
- **Datagram sessions open again** (`room-link.ts`): one lost when the network changed stayed lost for as long as the room. Now after 3, 10, 30, 60, then every 180 s, at once when the browser says the network is back, while the room has datagrams on; a session that lasted 30 s starts the waits over. The console and Diagnostics get the first failure of a row, not each try. The server needed nothing: a member's token holds while they are in the room.
- **Lost is what `closed` says**: Firefox leaves a pending read of the datagrams waiting for ever once the session is lost; Chromium ends it.
- **Checks.** Chromium and Firefox in one room, their datagrams through a UDP relay that was cut: the loss noticed after 21 s and 45 s, tried again, open again once restored; none tried while the host had datagrams off, open again when back on.

## D248. A game waits for a disc the server does not give

A game in a room froze without a word: a filter before the server had taken the player for a crawler (each block of a disc has its own URL, each game in the library its picture) and sent every request to a captcha on another site. The room's WebSocket, open already, stayed. The core got a read error for each sector: the PlayStation's drive told the game so, the PS2's gave it zeros; the game asked again without end, hundreds of requests a minute.

- **The read waits** (`disc-reader.ts`, `readNow`): no answer, 401, 403, 408, 429 or 5xx, and the block is asked for again after 0.5, 1, 2, 4, then every 8 s, the worker stopped in the middle of the instruction. The core never knows, so the game goes on where it was. Other statuses (the disc changed, or is gone) are errors as before.
- **The page says so** over the picture, from the second failure on: refused, with a button to open the site in another tab, where a captcha or a login can be answered; or not answering. The worker cannot tell which (a redirection to another site is stopped by the page's policy, and looks like no answer): the page asks for `/api/me` without following redirections.
- **Not the emulation's time**: the wait is left out of the frame times, which would lower the resolution.
- **Diagnostics** keep events refused with 401, 403, 429 or 5xx, and send them later; "Waiting for the disc" and "The disc is back" are new.
- **In a room** the others wait for this member meanwhile, as for a slow one.
- **The filter's side**: whoever runs one should let `/api/games/<id>/files/<n>/blocks/<n>` and `/api/games/<id>/images/<kind>` through when they are answered with success (README).
- **Checks.** A proxy that redirects elsewhere, or hangs up, then lets through: Tekken 3 in Chromium and Firefox, Jak and Daxter in Chromium from its first block; each goes on, frame times unchanged. Leaving the game while refused works.

## D249. The PS2's graphics: less work a primitive, for the processor and for the card

Kya, Jak II and Need for Speed Underground 2's demo waited for the GS worker: 50,000 to 90,000 primitives a frame, each prepared whole whatever it draws. Behind it stood the graphics card: 24 ms a frame in Kya, on a fast one, where a pixel's 8×8 group went through every primitive near it, all 64 pixels in step.

- **What covers nothing is not recorded** (`gs/record.rs`, `Window`): off the scissor, between two pixels, without area. Half of Kya's triangles.
- **Vertices are taken in runs** (`gif.rs`): the two layouts games send most (PACKED ST, RGBAQ, XYZ; REGLIST UV, XYZ2) go straight to the vertex queue, not a register at a time.
- **A primitive's record is a head and a body** (`prims.rs`): the head says where it is, the body holds only the attributes its registers use. 48 words before; as few as 5 now.
- **Where a batch has drawn already, nothing is checked again** (`Seen`): with the same registers, in the same 64×32 cells, a primitive cannot meet a conflict the earlier ones did not. Kya's conflict tests nearly all go.
- **Commands reach the GPU's lists 1,024 draws at a time** (`feed`, `finish`): they stay in the processor's cache; a frame's are megabytes.
- **The card looks for coverage first** (`gs.wgsl`). A batch's primitives are listed by tile of 64×32 pixels, in runs of 32. In each 8×8 group the invocations share out those primitives and mark which pixels each covers; then each pixel shades only those that cover it, in order. The depth test comes before the texture.
- **Tried, and dropped**: keeping a pixel's colour and depth in registers between primitives (no gain); a few runs marked at a time instead of all (none either); rectangles marked by rows and columns (one game better, two worse).
- **Measured.** GS worker, ms a frame in Chromium: Kya 18.8 to 11.2, Jak II 17.2 to 11.1, the demo 23.9 to 14.9. The card (RX 6900 XT): Kya 23.4 to 7.8, Jak II about 20 to 8.7, the demo 9.9 to 9.3. Frames a second: the demo 39 to 60 (Firefox 36 to 48), Kya 50 to 54, Jak II 51 to 53, where the emulation worker is now the limit.
- **Checks.** The whole state, GS memory with it, is the same to the bit before and after on four games in Chromium and two in Firefox. Two new tests: vertices in runs against one register at a time, and a pile of 6,000 primitives of all kinds on the GPU against software.

## D250. A loop that waits for its compiled code gets it at once

Loading stuttered: up to 130 ms a frame, a few frames at a time. A block of EE code was compiled in the background, and put in use at the end of a frame; the browser only hands a module back between two frames. So a loop just loaded (unpacking a level, most often) was interpreted for three frames, 3 to 5 million instructions each.

- **Compiled at once** (`ee/jit`, `URGENT`): after 4,096 blocks interpreted for want of their module, the module of the one running is compiled there and then (`Backend::compile_now`), a millisecond or so. What the browser returns later is dropped.
- **Modules ready are put in use before a frame**, not only after.
- **Past 128 blocks compiled in a frame, a block must have run 64 times**, not twice: much of what a game runs while it loads, it runs a few times only.
- **Not needed after that: remembering each game's code from one time to the next.** It would save the rest of the compiling, some 0.3 to 1 s spread over a start; see DEFERRED.md.
- **Measured** over the first 52 s of three games, Chromium: frames over 50 ms from 16 to 4 (Jak and Daxter), 22 to 2 (Nightfire), 44 to 7 (GTA III); time beyond 20 ms a frame from 1.8 to 0.8 s, 1.7 to 0.3 s, 4.2 to 1.1 s. In Firefox, over the first 38 s of the same games: frames over 100 ms from 38 to none, over 50 ms from 58 to 5. The speed once playing is the same.
- **Checks.** The same state at the end of those 52 s, to the bit, before and after; the timing never depends on what is compiled. A test for a module compiled at once while the browser has it too.

## D251. Three games far under full speed, four causes

Timing 83 scenes of the PS2 library (.reports/PS2-ROADMAP.md) left three under 50 frames a second in Chromium: True Crime 19, SSX 23, Tony Hawk's Pro Skater 3 39. They had four causes, and none was the emulation's raw speed.

- **True Crime: its picture recoloured in place**, in 7,800 strips of 16×2 pixels, each a batch. D244's test for a pixel reading its own word wanted the texture to start where the frame does; the game takes each page of the frame as a texture of its own. Any page of the frame will do now (`is_own_word`): 7,849 batches a frame to 69.
- **True Crime again: VU1's programs compiled for ever** (`vu_jit`), 14 a frame. The game changes some of its microcode in the middle of each frame. A program compiled before the change, with nothing of what changes in it, still fitted after it; at a jump into the changed part it was compiled again with that, so it no longer fitted the next frame's start, and was compiled from nothing, a jump at a time. Complete versions of both were kept, unused. Now a program that stops at a jump it does not know gives way to a version that does: 4,632 compilations over 320 frames to 115.
- **Tony Hawk's Pro Skater 3: its waits cut short**, by an interrupt every 0.1 ms. A wait (`ee/wait.rs`) was given up at each interrupt and looked for again, which took longer than what was left of it. A wait that changes nothing is now kept through the interrupt: back at its start with the registers it uses, its memory and its code as they were, the EE is in it still (`same_wait`). 44% of the EE's time skipped, from 3%.
- **SSX: 384 bytes of GS memory a frame**, the depth buffer around the sun. Four things, of which the first two matter in any game that reads back: only the pages asked for are copied, not 4 MB (all of it once a game reads much of a picture, as before); the GPU is given an empty submission every quarter of a millisecond while a readback is awaited, browsers looking every few milliseconds only whether it is done (52 ms a readback to 18 in Firefox); what the game draws is sent as the frame goes, not when it asks (`draw_ahead`); and the GS worker gives the GPU 4,096 draws at a time, which it draws while the next are prepared.
- **What is left in SSX** is its own order: it draws its whole frame at once, then waits for the depth. VU1, the preparation and the card can hardly overlap (.reports/DEFERRED.md).
- **Guesses that measuring proved wrong**, for the next time: that SSX waited for the 4 MB copy, then for drawing sent too late (it waited for the browser to look); that True Crime's VU1 was interpreted, then that it had many versions of its microcode (it had two).
- **Measured** in Chromium: True Crime 19 to 92 frames a second, Tony Hawk's Pro Skater 3 39 to 65, SSX 23 to 31, Tony Hawk's Pro Skater 4 50 to 59; in Firefox, 12 to 63, 34 to 90, 13 to 30, and SSX 3 28 to 42.
- **Checks.** The state after 120 frames, GS memory with it, is the same to the bit before and after in those three, Jak II and Kya. New tests: a wait gone on with after an interrupt (and not when the handler changed its memory or its code); small readbacks; a channel changed in place page by page, against software; two versions of a program alternating.

## D252. The library is a crate of its own

The desktop app needs what the server knew: scanning directories, reading zips, identifying games against Redump, their covers and cheat codes, the open-source BIOSes. All of it moved from `crates/server` to `crates/library`, without HTTP or a database; the server keeps what is about users. What each needs in its own way (when to index zips, where files are served from) stays with it.

- **Zips' seek indexes.** The server builds them all in the background, as before. A computer of someone's own does not read its whole library unasked: a zip is indexed when its game's page is opened, and Play waits for it, saying so.
- **Save icons were cut** (found while showing them in the app, and true of the web app): a PlayStation 2 icon's shapes can weigh more than one in all, so the model reached past the frame taken around each shape alone. The frame is now taken around the model as its animation has it.

## D253. Natively, the same compilers, through Cranelift

The cores' compilers write WebAssembly, for the browser. Three ways to run natively: a second code generator for each (four compilers, twice), interpreting (far too slow for the PlayStation 2), or translating the modules. `crates/native-jit` translates them with Cranelift.

- **What is played is what the web app plays**: one compiler to improve, one to test. Compiled and interpreted, nine PlayStation 2 games end in the same state, to the bit.
- **Only what our modules use** is translated, not WebAssembly at large; no runtime such as Wasmtime around it, whose calls in and out would cost at every block.
- **32-bit addresses, as in the browser**: the process's allocator hands out memory from a 4 GiB window reserved at the start, so an address in the modules is an offset in it.
- **Cranelift's optimisations are off**: they took longer than they saved; the modules are optimised already.
- **A hypervisor instead** (running the MIPS code as it is) was considered: there is no MIPS processor in a PC to do it.

## D254. The desktop app: one Rust library, each system's own interface

- **Native interfaces, not the web app in a window**: Kirigami for KDE Plasma first, Windows 11's and macOS's own later.
- **A C interface between them, in JSON** (`crates/desktop-ffi`), rather than Rust bindings to Qt: a Swift or C# interface can use the same. The few calls a second make JSON's cost nothing.
- **The picture in a child window**, given to wgpu, rather than drawn through Qt's scene graph: no copy between two graphics contexts, no wait for the interface's frames. Wayland then has no way to draw Qt's items over it: the pause menu hides it, and shows a still.
- **SDL 3 for sound and controllers**: the widest list of known controllers, and the same on every system.
- **Everything from nixpkgs**: Qt, KDE Frameworks, SDL and Rust are what `flake.lock` has, updated with it. CI builds the package.
- **Rooms later.** They need the browser's netplay done again in Rust.

## D255. The desktop app signs in through the browser

The app shows a server's games beside the computer's, and shares its memory cards and save states.

- **Signing in** works whichever way the server has (OpenID Connect or a password), without the app seeing a password: it opens `#/link/…` on the server in the browser, where the user, signed in there, lets it in. The answer comes back to a port the app listens on, on the computer itself only.
- **What comes back is not enough to sign in** (as OAuth's PKCE has it): the page makes the session with the hash of a secret only the app has, and the code it sends back works with that secret alone. Nothing is added to the database: the session's row holds the hash of the two together.
- **Then an ordinary session**, sent as `Authorization: Bearer`; signing out ends it on the server. It is kept in a file only its user can read.
- **Discs are read as they are played**, in the server's blocks, eight ahead, and kept (40 GB, the oldest go first).
- **Cards are written here before they are sent**, and kept until the server has them: a server out of reach loses nothing. A card open in two places at once keeps the last one's saves, as in two browsers.
- **States are the same file in both**: a state saved in the app is loaded in the browser, and the other way round (checked with a PlayStation 2 game).

## D256. One workflow: checks, then the image

Release was a workflow of its own, started by CI's end (D201). It had to check whose CI run had ended, and find out which commit it was about. It is now the last job of `ci.yaml`, which needs all the others.

- **When it runs**: on master, and for version tags (`v*`), never for a pull request or the merge queue. A tag's image, built at once before, now waits for the checks too.
- **The right to publish images** is that job's alone.
- **yamllint's version** is in `.github/yamllint/requirements.in`, with everything it installs pinned by hash in `requirements.txt` beside it; Renovate updates both, as any Python project's. The version was in the workflow, found by an expression of ours.
- **yamllint's own defaults** for the start of documents (`---`, required) and for truthy values.

## D257. Rooms in the desktop app: the website's protocol, written again

The app opens and joins the website's rooms: same codes, members, controllers, chat, split screen and rollback, and what the host starts opens for everyone.

- **The same messages, a second implementation.** `crates/player/src/netplay.rs` is `netplay.ts` in Rust: lockstep for the PlayStation 2, rollback for the PlayStation. Running the website's own code in the app would have needed a JavaScript engine beside the console; sharing one written in Rust would have meant rewriting what works in browsers. Its tests play whole rooms with late, lost and repeated messages, members who come, leave and drift.
- **The disc.** The server's copy when it has the game: a copy in the player's folder is used if its serial and track sizes are the same, else everybody plays the server's. A game the server has not is played by those who have the same disc in their folders (or choose it, in a browser). A BIOS everyone can have is preferred.
- **Guests keep nothing**: the host's memory cards and state come with the game, and only the host's are saved.
- **In a room the game goes on behind the menu**, beside it rather than under it. Save states, cheats and fast-forward are not offered: the others would not follow.
- **Direct connections** came with D263; else inputs go through the server, as datagrams where it has them. The server no longer lets small messages wait for the next (`TCP_NODELAY`).
- **Found with it, and fixed in both:**
  - A member still loading the game was given a controller at once, in the host's machine only, and drifted. The host now names only members who run the game.
  - A member who left the game (the host started another, a connection was lost) lost their controller for good. One freed by its holder's leaving now goes to the next who comes; one the host took back by hand stays free. A new host with nobody holding a controller takes the first.
- **Lines are batched** by the PlayStation's scaled renderer (`ps1-gpu`), as triangles are: each pixel finds which of a line's steps cover it, at most as many as the scale. They ran one by one, each in a single thread of the graphics card: a menu of Tekken 3 with 270 of them a frame fell from 50 to 12 frames a second at 3x on a fast card, on the website with WebGPU too. A test compares them with the software's, at each scale.

## D258. A controller works the app's menus

- **By place, not by order.** Kirigami's pages are made for a mouse and Tab. The D-pad looks for the nearest control in that direction on the screen, those scrolled away included, so that new pages work without a word about controllers. Shoulder buttons change page or tab.
- **Keys do the rest**: choosing sends a space, going back Escape, and lists and sliders get the arrows. What works with a keyboard works with a controller.
- **The Guide button opens the game's menu**, or Select and Start held for a second, for controllers without one (or whose Guide button the system keeps).
- **A button held when the menu closes** reaches the game once released and pressed again.
- **Only while the app is in front**: another application may be using the controller.

## D259. The desktop app is published as closures

CI publishes the desktop app already built, for x86_64 and aarch64: what `nix build .#texel-desktop` gives and all it needs to run, as `nix-store --export` writes it, compressed (450 MB for x86_64), with its store path, `SHA256SUMS` and a build attestation.

- **A closure, not a program alone**: what Nix builds refers to its libraries by their paths in the store. Imported, it runs whatever the computer has; there is no binary cache to keep.
- **Named as the image's tags are**: master's is `edge`, one pre-release replaced each time, so that its addresses never change; a tag `v*` makes that version's release. The new files go to a draft first, so `edge` is only missing for a moment. Older builds of master are not kept: any commit can be built from the flake.
- **The version is Cargo.toml's** alone; the package and CMake read it there, and a tag that differs from it fails.
- **Rights.** The jobs that run the project's code only hand files over. The last job, `publish-desktop`, hashes, attests and publishes them once every check has passed, and runs nothing of the project.
- **The dependencies are compiled apart** (`dependencies` in `nix/desktop.nix`: the library's derivation with empty crates), and CI keeps the result until a manifest, Cargo.lock, the toolchain or nixpkgs changes. The library then compiles only our crates, twice (built, tested). Only what is installed is optimised across crates, not the tests. On four cores: 295 s before, 177 with the dependencies kept, 55 with the lighter tests too.
- **Only master saves caches**, of GitHub's 10 GB: a pull request's could only be read by itself. The checks' builds are without debugging information, to keep less.
- **Both architectures are built and tested for every change**, each on its own kind of machine. Games go the same way on both: four PlayStation 2 games run two seconds from a state, compiled, gave the same hashes of the machine on x86-64 and on (emulated) ARM.

## D260. The website points to the desktop app; the app says its commit

- **The footer** (which processor: no longer asked, D288) names the desktop app to browsers on Linux, x86-64 or ARM64, and links to the `edge` release's page, which has both architectures and how to install them: a closure alone, downloaded, would be of no use. Other systems see nothing until there is an app for them. Chromium's user agent says x86_64 on any Linux, so its client hints (`userAgentData`) are asked; Firefox's user agent is believed. Android and ChromeOS, which call themselves Linux, are left out.
- **The About page** shows "0.1.0 (1e48ee7)", and says when the build had local changes. The flake gives the commit to the package's C++ part alone: a new commit does not build the emulators again. Built by hand, CMake asks git, again after each commit.
- **Downloaded discs** (D240) are listed one by one on the account page: the game, how much of its disc is there, since when. One in use in another tab cannot be removed, and says so.

## D261. PlayStation programs are played, Net Yaroze games among them; none is bundled

The Net Yaroze was Sony's kit for hobbyists (1997). Its games went round on magazines' cover discs, which are discs like any other, and as files for the kit, which loaded them from a PC next to Sony's library. Tools since make those into one program (`PS-X EXE`), as other PlayStation homebrew is.

- **A program is a disc.** `texel-disc` makes one up around the file: an ISO 9660 volume whose root holds it as `PSX.EXE`, which BIOSes start from discs without `SYSTEM.CNF`. Everything that takes discs then takes programs, unchanged: the library, zips, discs from the computer, rooms, the desktop app, memory cards and save states.
- **The BIOS's shell is skipped** for them, and only it: returned from at once, the BIOS sets up its drive and loads the program itself. The shell stops at discs without Sony's licence text and logo, with the BIOSes of Japan and of the PSone; writing those on the made-up disc would be copying them. Putting the program in memory in the shell's place, as `headless` does, is too early: the drive's interrupts are not on yet, and a Net Yaroze game then waited 15 seconds for them. The PlayStation's logo is not shown.
- **Told by their content**: Windows programs in the same folders are left out silently. One that does not fit in the console's 2 MB is listed with why it cannot be played.
- **No game is bundled.** Nearly all have no licence, so they are their authors' to give. The few that have one (GPL, MIT, public domain) contain Sony's library once made into one program. That library rewritten freely would change this.

## D262. WASD is the left stick, and the mouse can be the right one

The keyboard had no sticks: WASD and the arrows were both the D-pad, and games that look around with the right stick could not be played without a controller. WASD is now the left stick, C and V press L3 and R3, and the mouse can be the right stick, with R1, L1 and R3 on its left, right and middle buttons. While Analog is off, WASD is the D-pad, so games without sticks play as before. The mouse is off until asked for: it has to be captured, which would surprise in a game that has no use for it.

- **A stick says how fast to turn, a mouse says how far.** The mouse's way is added up and played back as a stick held for as long as that way takes, smoothed over 35 ms. What a full stick cannot play in 120 ms is dropped, or a flick would go on turning after the hand stopped. The smallest push starts at a quarter of the stick's course, past most games' dead zones. The game's own turning speed still is the limit: this is not a PC game's aim.
- **Same constants in both players** (`frontend/src/mouse.ts`, `crates/player/src/mouse.rs`): one setting, the speed, multiplies the mouse's moves. A full stick stands for 0.7 pixels per millisecond, tried on Kya; by hand it is still to be judged.
- **In the browser** the Pointer Lock API captures it, by a click on the picture. Pausing, or Escape, lets it go.
- **In the desktop app** Wayland's pointer constraints and relative pointer are used; on X11 the pointer is grabbed and put back in the middle (under Xwayland that does not hold it, but the app speaks Wayland there). The picture is a surface inside the window's: KWin grants a lock only on the window's own surface, other compositors on the one under the pointer. The app asks for both.

## D263. Direct connections in the desktop app

The app's rooms have the website's direct connections (WebRTC): with the server's STUN and TURN servers, the same messages and the same retries, so that the app and browsers connect to each other. The host turns them on or off in either.

- **The `webrtc` crate**, all in Rust, with the TLS library the app already has: Google's own library would have added a C++ build of its size. It brings some fifty small crates.
- **Everything still goes through the server too**, as on the website: a path that fails costs nothing but its gain. Each member's line says how they are reached (direct, relayed, or why not).
- **Relays over TLS** are checked against the system's certificates.
- `TEXEL_ICE_RELAY=1` in the environment allows relays only, to test them. Tried between the app and Chromium: straight, and through coturn over UDP and TCP.

## D264. The desktop app's pages say what the website's do

Games, BIOS images and memory cards were bare lists in the app. They now have the website's tabs by console, descriptions, facts, filters, sortable columns and dump badges, and the Controllers page its drawing. Covers side by side are still there, a button away.

- **Descriptions are looked up by the library**, for the server and the app alike: `metadata.rs` moved from the server to `texel-library` (`details.rs`), like the comparison with Redump (`verify.rs`). A game the server has takes the server's description. Others are looked up at Wikipedia and Wikidata one by one, 3 seconds apart; once refused, the next waits a minute (the server's too).
- **One list of notes on the PlayStation's BIOSes** (`crates/library/src/bios-notes.json`), read by the website's build and by the library. The other words shared by the desktop apps to come are in `words.rs`.
- **Dumps are checked when asked**, one game or all, not in the background as on the server: it reads whole discs, on someone's own computer. The checksums are kept, by file, size and date. A game checked may get another name: several versions of a disc share a serial, and only the content tells them apart.
- **The drawing is an SVG** made in QML with the theme's colours, from the website's shapes: Qt draws it as it is.

## D265. The desktop app learns from earlier plays what a game reads next, and teaches it

D240's counts, for the server's games in the app too: its plays help browsers, and theirs help it. It had only asked for the 8 blocks after the last ones read, so each jump on the disc stopped the game for a round trip.

- **The website's rules** (`crates/desktop/src/reads.rs`): the 12 likeliest blocks to follow, down to one chance in ten, then a few in order, or up to 8 where nothing is known. The server is told every 20 s, and when the game ends, what was read after what: blocks already kept on the computer count too, since the order is what is learnt.
- **Blocks next to each other are asked for together**, up to 4, and each can be used as soon as it is there. At most 8 are on their way at once: the game's own reads share the line.
- **The console says when it jumps** (`FileReader::jumped`): after a loaded state, nothing is counted between the last block and the next; after a reset, the disc starts again.
- **Older servers**, which do not learn, are told nothing; without an answer in 5 s the game starts all the same.
- **Measured** without a window, 90 ms each way, 45 s from the start with the same buttons, nothing kept on the computer. Time the games were stopped, before; at the app's first play; at its third:

| Game | Before | First | Third |
| --- | --- | --- | --- |
| Tekken 3 (the server knew it from browsers) | 3.9 s | 0.4 s | 0.6 s |
| Crash Bandicoot 3 | 1.2 s | 0.4 s | 0 s |
| CTR | 4.6 s | 2.7 s | 0 s |
| Jak and Daxter | 7.7 s | 4.8 s | 0.1 s |

## D266. Net Yaroze games are listed when asked; programs find the GTE on

Net Yaroze games come by the hundred, most of them small: they buried a library's other games.

- **A box among the filters** (a tab since D289), "Net Yaroze (N)", on the website and in the desktop app; not ticked at first, and remembered (by the browser, in the app's settings). Without it these games are in no list, count or filter's choices. It is there only when the console has such games. A tab of their own was the other idea: they are PlayStation games like the others, and a search should be able to cover both.
- **Told by their directory's name** (it starts with Net Yaroze, whatever the case and the separators; the library's own directory counts, what holds it does not). The files say nothing sure: many programs carry Sony's library without being Net Yaroze games, and collections on a disc look like any disc.
- **The GTE is on when a program starts.** The BIOS's shell leaves it on; it is skipped for programs (D261), and two games that use the GTE without turning it on (Hipower Battlers, Ai no Yosei Tomomi-chan) stopped at once.
- **Some programs need files from their disc**, the kit's sound bank above all (`\DATA\SOUND\STD0.VB`): alone they are silent, or crash. They have to be made into a small disc image with those files.

## D267. A missing picture is answered with nothing, not with a 404

Many games have no cover, title screen or screenshot, and a page asks for a screenful of them at once. CrowdSec counts bursts of 404s as probing, and banned players for browsing the library.

- **204 No Content**, for the library's games and for discs on the player's computer, an unknown serial included. An `<img>` fails on it as on a 404, so the website shows its own fallback, with nothing red in the browser's console. A placeholder picture would have been taken for the real one. A list of which pictures exist would mean looking them all up beforehand.
- **What does not exist at all is still a 404**: a game's id that is not in the library, a kind of picture there is not.
- **The desktop app keeps only pictures** (PNG): before, it kept whatever a successful answer held. Versions older than this one keep the empty answer; the next version ignores those files, and asks again.

## D268. What each file was found to be is remembered between starts

The library read every disc's headers again at each start: minutes on a network share.

- **`seen.json` in the cache** (`crates/library/src/seen.rs`), for the server and the desktop app: what each file was found to be, by path, with its size and date. A file is read again when either changes. It is saved every 10 s during a long look, so that one interrupted goes on from there.
- **Measured** on 226 games on a network share: 272 s the first time, 12 ms the second.
- **The app counts** the files read and those to read while it looks.

## D269. The desktop app downloads the server's games, and plays them without the server

- **A disc is whole or it is not listed.** The blocks are those a played game keeps; a download asks for the missing ones, one disc at a time, and gives way to a game being played. With them come what the game needs: its BIOS, cheat codes, cover and the server's memory cards it is played with. Downloaded discs do not count in the 40 GB kept for the others, and stay until removed.
- **While the server does not answer**, only the games downloaded whole are listed, from the server's last answers. Signing out forgets those lists.
- **A server's memory card written meanwhile** is sent when the server is back. If the card changed there too, neither is lost: the server's stays as it is, and this computer's becomes a new card, "NAME (computer)". Merging them was the other idea: two saves of one name cannot be merged, and a wrong guess loses hours of play.
- **The server's save states** are not there without it.

## D270. The desktop app starts the console alone, and sends diagnostics

- **"Start the Console…"** on the BIOS page, as on the website, with a choice of memory cards that is remembered for each console. Not while in a room.
- **Diagnostics**, when the server's administrator turned them on: rooms, and the server's games played alone, with the website's kinds of entries, so that the Diagnostics tab shows both side by side. "Report a Problem…" is in the pause menu while something is recorded. A game that is only on this computer is never recorded. The app does not measure the time of each frame.

## D271. A server's game has the memory cards it had on the website

The app put its own first card in every game's first slot. A game saved on the website seemed to have lost its saves, though the Memory Cards page listed them.

- **In order**: the cards chosen in the app for this game; the app's first card, if it has saves of this game; the cards the game was last played with on the server; the app's first card. The second is for those who already saved in the app: their saves do not disappear in turn.
- **Saves of a game** are told by its serial, which their names carry. A game that names them otherwise gets the server's cards.
- **The other way too**: a game played in the app with the server's cards has them next time on the website.

## D272. The PS2 code that runs most is compiled again in large functions, by a worker

Each block of the EE's code was a WebAssembly function, going on to the next through the function table: some 34 instructions of the computer's for each one of the EE's in Colin McRae Rally 2005. And browsers optimise a function only once it ran much, which thousands of small ones take long to do: a sixth of the blocks' time was still in code not optimised.

- **Groups.** A block found running at the start of eight time slices is compiled again with all those it leads to (`compile::group`), up to 3,000 instructions in one function, where a jump from one to another is a branch. Leaving out the blocks seen running less made it slower: what counts is that jumps stay inside. Small groups (400 instructions) gained half as much.
- **Exactly the same console.** A jump within a group goes on only where the function table would have; the slices end at the same places. A group is dropped when the code of one of its blocks is written or mapped elsewhere, and its blocks run apart again.
- **In a worker** (`warm-worker.ts`). Browsers compile a function on the thread that first calls it: 0.7 ms a group, in the emulation's time, which cost more than groups brought back while a game loads (−13%). Workers share a module's compiled code, so that worker compiles each group and runs it for nothing until the browser optimises it; it is used half a second later. Machines with fewer than four cores have no such worker, and no groups.
- **Measured** (frames per second, same end state): Chromium, once warm: Colin McRae +10%, Tony Hawk's Pro Skater 4 +4%, Kya, Jak and Jak II +2%; just after loading: +17%, +7%, +4%, +2%, 0. Firefox, once warm: Colin McRae +16%, Kya and Jak II +8%.
- **Not in the desktop app**: Cranelift optimises every block at once, and groups changed nothing there (±2%).
- **Tried and dropped**: having the browser optimise the single blocks early, by calling them for nothing (0 to +3%).

## D273. Triangles go to the graphics card by their corners

In Colin McRae Rally 2005 the GS's worker spends most of its time writing primitives for the graphics card: 86,000 a frame, each triangle with its edges and the planes of its colours, depth and texture worked out (11 MB a frame).

- **By corners.** A triangle is now its three vertices, and the shader works out the edges, the top-left rule and the interpolation. Triangles of a strip follow one another, so that each shares two vertices with the one before: 3.4 MB a frame instead of 11.
- **Large triangles as before.** One spread over more than 1,024 pixels keeps its planes: the shader's 32-bit sums would not hold it.
- **Upload buffers as large as the largest needed so far**: they were thrown away and made again as sizes went up and down.
- **Same picture**: in 10 games, at most 0.06% of the pixels differ by more than 2 (of 255) from the planes' picture.
- **VIF1 reads main memory in place** (`Bus::vif1_in_ram`), when a transfer lies there in one piece: its data was copied once more on the way to VU1. +1.4 to +1.8% in three games.
- **Tried and dropped**: mapped upload buffers in Chromium as in Firefox (the GS's worker 7% faster, but the emulation 3% slower); writes in pieces of 64 or 256 KB (nothing).

## D274. Time slices in which nothing happens run in one go

The EE and the IOP run in slices of 512 EE cycles, some 11,500 a frame, with the timers, the video timing and the DMA moved on at the end of each (D50). At nearly all of those ends nothing happens.

- **The EE: stretches** (`Ps2::ee_slices`, `Bus::quiet`). Before running, the number of slices until something can happen is worked out: a timer reaching its value, a vertical blank, the SIF or the IPU with work, VU0 running, a SIGNAL to wait for, a wait to look for. They run in one go, and time is added at once. Colin McRae's 11,000 runs a frame become about 830.
- **Cut where the EE looks** (`Bus::reach`). When the EE reads or writes anything beyond its memory in a stretch, time is first brought to the slice it is in, and the stretch ends with that slice. Which slice that is depends on where the last jump landed (D207), which compiled code notes at each jump.
- **The IOP: its idle loop** (`IopSide::idle_slices`). Slices spent in the kernel's idle loop pass together, up to the next sound sample, timer, transfer or blank.
- **Exactly the same console.** Nothing is approximate, so everything can be compared: `cargo run --release -p texel-ps2 --example slices` compares the whole states of two consoles each frame, one of them running slice by slice. The same in 12 games, with waits skipped and without; compiled, interpreted and the version before agree too.
- **Groups (D272) are found by the blocks at the start of slices**, of which there are now fewer: a stretch counts for several (`SAMPLE_OF`). Without that, half as many groups were made and the gain was lost.
- **Measured** in Chromium, on top of D273: Jak II +7%, Kya +6%, R-Type Final +5%, Need for Speed Underground +4%, Tony Hawk's Pro Skater 4 and Colin McRae Rally 2005 +2%.
- **D273 and D274 together**, against the version before, frames per second: in Chromium Colin McRae Rally 2005 41.3 → 44.7, Jak II 51.0 → 55.1, Kya 57.4 → 61.9, Need for Speed Underground 61.1 → 65.6, Tony Hawk's Pro Skater 4 66.6 → 68.8; in Firefox 32.1 → 36.4, 44.3 → 44.3, 48.0 → 53.4, not measured, 61.4 → 64.4.

## D275. VU programs do not work out sticky flags that are set already

The VUs' status register has four sticky bits: some result was zero, negative, underflowed, overflowed. Each arithmetic instruction of a compiled program kept what they come from in four vectors, for the rare instruction that reads them. In most games all four are set nearly all the time, as nothing clears them: working them out again changes nothing.

- **A program is compiled for the sticky flags set when it starts** (`compile`'s `sticky`), and leaves out the work for those. It runs only with them set (`Program::fits`); with fewer set, another version runs. Only FSSET clears them within a program: one that has it is compiled for none.
- **A version working out flags that are set already gives way** after 64 runs (`WASTED`) to one that does not, with the same places to start at.
- **Three vectors instead of four, for the flags not set**: underflow and overflow both come from the bits taken away when a result is brought into the VU's range.
- **Exactly the same console.** 48,000 random programs with random flags end the same as interpreted, pipeline included, and the states of ten games are the same as before.
- **Measured**, frames per second: in Firefox Jak II 44.4 → 50.6, Colin McRae Rally 2005 36.0 → 38.0, Midnight Club 3 51.1 → 53.2, Kya 53.0 → 53.5; in Chromium Jak II 54.7 → 56.5, the others 0 to +1.4%. VU1's worker is what held Jak II back in Firefox, busy 22 ms a frame, now 19: that is why D274 gave nothing there.
- **Tried and dropped**: leaving out the narrowing between a MADD's product and its sum, not exact, to see what it could give: nothing.

## D276. VU programs are optimised by the warming worker while they run

Firefox optimises a function only once it has run much, some 400,000 calls for a group of a large VU program (D172): the first 10 to 20 seconds after loading were slower there. D272's worker does this for groups of EE blocks, but gives them back compiled, and VU1's worker cannot take anything back: it blocks on its pipe for good (D57).

- **Nothing needs to come back.** Threads share a module's code. VU1's worker compiles a program and runs it at once, as before, and hands the same module to a warming worker of its own (`setVuWarmer`, `Warmer.optimise`). That one calls the program's groups for nothing until the browser optimises them, and the program running gets the faster code. VU0's programs go to the emulation worker's.
- **Called for nothing**: in a memory all ones, where the PC is none the group has a block for. The compiler makes nothing more for it.
- **VU1's worker waits for its warming worker to load**, five seconds at most: workers load through the one that started them, which will block.
- **Measured** in Firefox, frames per second, on top of D275: just after loading, Midnight Club 3 42.4 → 52.8, Kya 54.0 → 55.3, Jak II and Colin McRae Rally 2005 the same (the emulation worker limits them there); 200 frames later, Jak II 51.3 → 56.6, Midnight Club 3 52.5 → 56.6.
- **In Firefox only.** Chromium optimises these programs soon enough: warming gained nothing there, and in 5 runs of 26 VU1 took 4 ms more a frame (Jak II 49 → 44 frames per second), in none of 16 without. Why is not known: perhaps it optimises with nothing learnt from real runs. (EE groups, D272, do gain there.)

## D277. Movies: reading the IPU's registers costs less

R-Type Final's movie was the only scene but SSX 3's, SSX's and Colin McRae Rally 2005's under 50 frames a second in Firefox. A movie player gives the IPU thousands of small commands a frame (five or six thousand there, nine in ten of them reading one code or skipping a few bits) and looks at its registers around each: some 20,000 reads a frame, each handed to the interpreter with all an instruction may need around it (time brought up to date, the end of a stretch of slices, the bus's decoding, then what may stop a block).

- **Those reads need none of it.** Commands are done at once here, so IPU_CMD, IPU_CTRL and IPU_BP depend on no time, and reading them changes nothing; nor does IPU_TOP while the FIFO holds its 32 bits. `helpers::exec` answers them first (`Ee::ipu_load`, `Ipu::peek`); anything else goes on as before.
- **Exactly the same console.** The states of six games, two of them in a movie, are the same as before every ten frames.
- **Measured**: the emulation worker takes 3% less a frame in R-Type Final's movie in Chromium, 1.5% in Firefox.
- **Tried and dropped**: the small commands done in place too when their bits are held (98% of them are): another 0.5% only, the time being in the decoding of the macroblocks.

## D278. The desktop app's VU1 draws directly, and drawing starts while VU1 still runs

The desktop app was slower than Chromium in some games (Kya 43 to 47 frames a second uncapped against 62), with none of its threads busy: its VU1 thread gave what it drew back to the console's thread, which had to wait for it before passing it on. The website has sent it to the GS worker directly since VU1's data can be placed before it exists (`rec::VU1`).

- **The same in the app.** `vu1q::Thread` gives VU1's GIF data to the drawing thread through a channel (`ToGs`, `FromVu1`), batches numbered as the website's are. The numbers go on from one VU1 thread to the next (a state loaded starts another), as what the last one made may not be drawn yet. A VU1 thread that fails says so there: the drawing thread does not wait for ever.
- **One batch at a time**, in the app and on the website. Whoever draws was told "batches 1 to 35 go here" and waited for all of them before drawing the first. In a game that waits for its picture in the middle of a frame, VU1 and the drawing ran one after the other: SSX, which looks at the depth buffer around the sun every frame. `replay_forwarded` now takes and draws each as it comes.
- **Exactly the same console.** Kya and SSX, 300 frames with a state saved and loaded every 100: the EE, its memory and the GS's memory are the same whether VU1's thread draws directly or not (`vu1_drawing_directly_changes_nothing`, run by hand: it needs a disc and a graphics card).
- **Measured**, frames per second uncapped: in the app, Kya 43–47 → about 80, SSX's race about 40 → 52–62 (full speed is 49.76). On the website, SSX 34 → 44 in Chromium and 32 → 40 in Firefox; Jak II, Kya, Need for Speed Underground 2 and R-Type Final within 1 to 2% of before.

## D279. A palette loaded already is not loaded again, and a few registers' setups are kept

Colin McRae Rally 2005 was the slowest scene left in the desktop app, at 42 frames a second, with none of its threads busy: the graphics card was, 25 ms a frame. The card's own timestamps, dispatch by dispatch, showed what the counts did not: 7 ms went to CLUT loads. The game goes back and forth between two textures every few triangles and loads the palette of each every time, 10,700 loads a frame, 58 of them different.

- **The slot that has it is used again** (`Loaded`), as long as nothing was written to the pages it was loaded from: by a transfer, a copy, or a batch drawn. A load of 16 entries keeps the other 240, so it is the same only from the same slot. A slot written more than half the slots ago is not used again: its turn to be written could come within the batch that would draw with it, and loads go before a batch's draw.
- **The setup of eight sets of registers is kept** (`Known`), not of the last alone, with where the batch has draws of theirs already (D249's `Seen`) and where the list has their registers. It holds with other draws in between, as those were checked against the batch, these included.
- **Exactly the same picture.** GS memory after 60 frames of six games is the same to the bit. Two tests compare with the software GS: palettes changed by a transfer, a draw or a copy between two loads, and one kept in use while 1,700 others are loaded. Each of the five rules above, broken on purpose, fails one of them.
- **Measured** in Colin McRae Rally 2005: the card 25 → 18 ms a frame, the processor's part of the drawing 6.9 → 5.1 ms natively. Frames per second uncapped: 42 → 60 in the app, 44 → 53 in Chromium, 38 → 39.5 in Firefox, where the emulation now holds it back. Need for Speed Underground 2 in Firefox 61 → 63; Kya and Jak II the same.
- **Looked at, and left**: the game also moves a colour channel about in 250 narrow strips a frame, each a batch of its own with its copy of a megabyte. Leaving them out altogether would save 2 to 3 ms of the card's time (DEFERRED).

## D280. The EE's compiled code is a third smaller, and its float arithmetic uses the computer's conversions

Colin McRae Rally 2005 ran at 39.5 frames a second in Firefox, held back by the emulation, against 53 in Chromium. Counted by the processor, Firefox ran about as many instructions a frame, but its thread waited for them twice as often (35% of its cycles against 18%): the code in use covered 1,570 pages of memory against some 500. The machine code itself showed why: after each access to memory, 60 bytes, came the 200 that hand it to the interpreter, which hardly ever run.

- **One function a module hands over to the interpreter** (`slow`), called with what differs. The machine code Firefox's compiler makes of Colin McRae's 48 busiest blocks went from 185 to 124 KB.
- **Too long to be copied** (`apart`). Firefox copies small functions into those that call them, so that at first nothing changed there: 1 KB that never runs, at their end, keeps them apart.
- **ADD, SUB, MUL and the MADD family** convert with the computer's own instructions between f32 and f64, some 40 machine instructions where there were over 100. These are wrong for the PS2's largest exponent and for denormals, so a result that may come of one is the interpreter's: any but 0 and those within a range where neither can have counted.
- **Instructions that only touch registers** are handed over without telling the interpreter the time, or asking it after (`helpers::alone`). SSX, whose FPU multiplies and divides as the console's units do, handed over 25,000 instructions a frame, 16,500 of them multiplies: 19 in 20 of these are by 0 or a round number, where the multiplier is known to be exact, and stay in compiled code now.
- **The table of memory's pages is below 32 MB** in the website's memory (`ROOM`): Firefox adds an instruction and a check to each access through an address beyond.
- **Exactly the same console.** Ten games, 500 frames each: the whole machine's state is the same every second. A new test runs each FPU instruction compiled and interpreted on 300,000 sets of operands, made of the edges: it found a mistake in the first version, for numbers 2^25 apart.
- **Measured**, frames per second uncapped, Firefox: Colin McRae 39.5 → 44.5, SSX 39.6 → 42.5, Tony Hawk's Pro Skater 4 66 → 69.5, Kya 54 → 56, Jak II 54.6 → 56.8, five others +1 to 3%. Chromium: Colin McRae 52.7 → 56.8, Kya 59.5 → 62.4, SSX 44.3 → 45.6, the others 0 to 3%. Compiled natively as in the desktop app, without drawing: +4 to 28%.
- **Tried and dropped**: having Firefox optimise single blocks early (it made Kya 10% slower), grouping blocks sooner, a dispatch cache four times larger (30% fewer returns to the emulator, no gain).

## D281. VU1's thread moves its data in bulk: DIRECT whole, masked UNPACKs a vector at a time

SSX's EE waits for nearly all of VU1's work each frame (7 of its 8 ms), so what VU1 saves there the frame gains. A profile of VU1's worker showed that a third of its time or more was not VU programs.

- **DIRECT's data** (path 2) was recorded for the GS a quadword at a time, each with its place in its packet worked out: 11% of VU1's time in SSX. It is copied in one go now, following only the packets' tags (`Gif::skip_bytes`), as an XGKICK's data already was.
- **Masked UNPACKs** read each element, and wrote each vector through the mask, with their own checks: some 80 instructions a vector. A vector is read at once now, its sign extended without a branch, and written straight into VU memory, as unmasked ones were (`unpack_masked`, `Input`). The other way there was is gone, which makes the website's module 300 KB smaller.
- **ITOF's results are not sanitized**: they are zeros, or from 2^-15 to 2^31.
- **Exactly the same console.** Ten games, 500 frames each: the machine's state is the same every second, and so are the GS's pictures in Chromium. 80,000 random VU programs end the same compiled and interpreted. A new test records random packets in runs and a quadword at a time.
- **Measured**, VU1's time a frame in Firefox: SSX 8.0 → 7.0 ms, Colin McRae Rally 2005 18.1 → 16.1, Jak II 16.0 → 14.3, Kya 10.9 → 9.6, Need for Speed Underground 2 9.1 → 8.0. Frames per second change only where VU1 is waited for: SSX 42.6 → 43.7 in Firefox and 46.2 → 48.0 in Chromium, Jak II 56.8 → 57.9 and 62.2 → 66.1.
- **Looked at, and left**: VU programs' float arithmetic (DEFERRED).

## D282. The EE's dispatch cache holds four times the code, VIF1's lists are read in larger pieces, and a slice cut by a look for waits ends on time

Colin McRae Rally 2005's emulation in Firefox, again: half its time was compiled code, a fifth the lists VIF1's DMA walks through (19,600 tags a frame, 2.7 million words).

- **Blocks put each other out of the dispatch cache.** Its 16,384 places covered 64 KB of code: 60% of the game's dispatches (9,300 a frame) found another block in theirs, left compiled code, and looked the block up in the map, waiting for memory. It has 65,536 now. With 262,144 the game gains no more, and those without such blocks lose 2%, the table lying over more pages of memory. (D280 tried it and saw no gain; why is not known.) The table of hot places (`heat`) stays as it was.
- **A tag and its data go to VIF1 together** when they lie one behind the other, as nearly all do (`vif1_run`, `tagged`); runs of NOPs are skipped at once; the search of UNPACKed data for what the GS signals reads four quadwords at a time; VIF words lie aligned in VU1's queue, so that its thread reads them in place.
- **A mistake found on the way, older than D279.** When the EE looks for a wait and comes back to where it began, the stretch of slices it is in is cut there (`Bus::reach`). What was left to run was only shortened if a wait was found: if not, compiled code could go on for hundreds of cycles past its slice, and read a timer two slices behind. In Jak X that made a clock of the game differ by 2 from the interpreter's. The larger cache let it happen more often, at places that depended on when blocks were compiled, which is how it showed. It is shortened either way now.
- **Exactly the interpreter's console.** Ten games, 250 frames each, with VU1 in its thread and without: the machine's state is the same every second as with the EE interpreted, Jak X included, ten times out of ten. The ten games' end states in Chromium are the same as before. New tests: random VIF1 lists with stalls and path 3's mask, against VIF1 taking a quadword at a time; the search for signals against its definition; a program that reads a timer in loops longer than a slice, compiled and interpreted (without the correction it fails in the fifth frame).
- **Measured**, the emulation's time a frame in Colin McRae Rally 2005: Firefox 22.0 → 20.4 ms, Chromium 17.1 → 16.0. Frames per second: 44 → 45.8 and 55.5 → 56.6, as the GS's thread (21.8 ms in Firefox) is now what holds it back. The other games within 1%; Jak X about 1% slower in Firefox, not in Chromium.
- **Tried and dropped**: places by 8 bytes of code, not 4 (twice the code in the same memory): blocks 4 bytes apart in the same loop then put each other out for good, and dispatches doubled. Smaller pipes between the threads, to stay in the processor's cache: Jak II waits for room in them (58 → 44).

## D283. The GS's thread records strips with their vertices once

The GS's thread was what held Colin McRae Rally 2005 back in Firefox (21.8 ms a frame). Nearly all that games draw is strips sent by VU1 as PACKED data: 91,000 triangles a frame there. Each was a command of its own with three whole vertices (128 bytes), each vertex was turned into the card's words three times, then compared with the triangle before to find that two were there already; and the area each covers was worked out twice.

- **A strip's vertices are recorded once**, as the words the card takes (`Strips`), and a triangle is the number of its last vertex and its area (12 bytes). `Command::Strip` is a run of them with the same registers. `GpuGs::feed` looks the registers up once a run and writes each vertex once; a triangle over a part of the screen where the batch has the same registers' draws is only counted.
- **Only for who takes the commands where they are** (`Rendering::Stream`: the browser's workers and the desktop app). `Rendering::Record` still has every triangle as a draw, for recordings that are kept or sent. Strips of one register at a time, fans, sprites and lines stay as they were.
- **The same pictures.** Six games' streams of 40 frames leave the same GS memory; ten games' end states in Chromium, GS memory included, are the same as before. New tests: random strips cut anywhere, recorded as strips and one vertex at a time, are the same triangles with the same registers and leave the same GS; and on the card, strips from a pixel to thousands, with every layout of vertex, leave the same memory as their triangles one by one.
- **Measured**, the GS's thread's time a frame in Firefox: Colin McRae 21.4 → 17.1 ms, Kya 11.0 → 7.7, Jak and Daxter 8.4 → 5.9, Jak II 10.0 → 8.1, SSX 6.8 → 4.9, Need for Speed's demo (mostly sprites) 15.6 → 14.0. Frames per second change where that thread was waited for: Colin McRae 56.4 → 60.2 in Chromium, Need for Speed 63.5 → 68.5 in Firefox. In Firefox Colin McRae stays at 46: its emulation (21 ms) is what is left.
- `ps2-gpu/examples/streambench.rs` times that thread's work on a recorded stream, without a browser (it replaces `setupbench.rs`).

## D284. The EE's waits are looked for where they were found before

Games wait in loops of their own for the frame's time to pass; such loops are found and skipped (`ee/wait.rs`). Counting the instructions of Kya's code showed a third of them in one of those loops all the same, and a quarter in SSX.

- **Why.** Trying whether a loop is a wait runs passes of it with the interpreter: some 450 instructions each time it is not one, and that is nearly all the finder's cost. So it keeps an account of cycles skipped against that cost, and looks once in 2 million cycles when it is spent. A game that works for half a frame had spent it when its wait came, slept through most of the wait, and so never earned it back.
- **Places that paid are remembered** (`Waits::known`, four at most, each with its own account). They are looked at instead of anywhere, whatever the credit; only one look in 40 is anywhere. A look at a place never reached again costs its account a little, until it is forgotten.
- **A pass that must go as the first did stops at its length.** Out of the loop, it went on for 2,048 instructions into whatever came next, up to five times at the end of each wait.
- **An instruction of a look costs 256 cycles** in the accounts, not 128: compiled wait loops run at half a nanosecond a cycle, a look's instruction takes some 75, and there is more around it. With 128, R-Type Final and Ratchet & Clank, whose waits are short, lost 1%.
- **Nothing else changes**: when the finder looks does not matter to what the console does. Ten games for 5 seconds, compiled, with VU1 in its thread and interpreted, are in the same state every second as with no wait skipped at all; the end states in Chromium are the same as before. A new test has a program that works, then waits, its credit spent.
- **Measured**, over three seconds: cycles skipped in SSX 78 → 280 million, Kya 390 → 533, R-Type Final 56 → 133; instructions run for looks in Tony Hawk's Pro Skater 4 2.4 → 0.25 million, Need for Speed's demo 2.5 → 0.4, Kya 2.4 → 0.43. Frames per second in Firefox: Tony Hawk 69.6 → 74.4, Need for Speed 68.9 → 71.2, Kya 57.7 → 59.5; in Chromium Tony Hawk 76 → 83, Kya 62 → 66. SSX gains nothing: it waits for VU1 and the card meanwhile. The other games are the same.

## D285. Each GIF tag starts with a Q of 1

Jak and Daxter: The Lost Frontier showed its picture small in a corner, the rest black or stretched, in software and on the card alike. It copies its picture to the screen with a packet that sets colours (RGBAQ) before any texture coordinate. An RGBAQ takes the Q the GIF keeps from the last ST, and ours kept it from one tag to the next. "The initial value is 1.0, and the Q value is initialized whenever the GIFtag is read" (EE User's Manual, 7.2.2).

- **Checks.** A new test. Of 30 games' pictures drawn in software, before and after D285 to D287, only this game's changes much; the glow around the sun in Jak and Daxter does very slightly at one moment, and a few pixels in Ratchet & Clank 3.

## D286. A VU0 program that waits for the EE is left alone until the EE writes what it waits for

Twenty games were brought into play for the first time to be timed. Ratchet & Clank 3 and Deadlocked were at 29 and 37 frames per second in Firefox. Two fifths of their EE instructions are one loop that hands work to a VU0 program running beside it: it writes a few vectors, sets a VI register, and VU0, which goes round a loop of branches until then, takes them. While a VU0 program was paused, every one of those moves left the EE's compiled code to let VU0 go on, for one turn of a loop that changes nothing.

- **Waiting is recognised** (`Vu::look`, `goes_round`): as a program pauses, whether its branches, with the VI registers as they are, come back to where it is through NOPs alone. Such a program is not run (`Vu::running`) until the EE writes a VI register, runs a macro instruction or writes VU0's code. The EE's compiled moves to and from VU0's other registers go on without leaving their block, and a stretch of slices is no longer cut for it.
- **Time.** The turns of the loop are no longer counted as VU0's work, so these games' clocks differ slightly from before. As it waits, its pipeline is taken to have emptied (Q landed, the flags seen), as it has on the console after a few turns.
- **The same in a room**: it is worked out from the state alone, and again when a state is loaded.
- **Checks.** 30 games, 3 seconds each: the machine's state is the same every second with the EE compiled and interpreted. A new test follows a program from one wait to the next and to its end.
- **Measured**, frames per second, Firefox and Chromium: Ratchet & Clank 2 53 → 74 and 57 → 83, Ratchet & Clank 3 29 → 43 and 32 → 51, Deadlocked 37 → 52 and 39 → 62.

## D287. VU1's programs go back to compiled code after a stop; SIGNAL may be 256 slices late

A compiled VU1 program stops where a jump through a register goes to a place it has no block for, or at a branch in another branch's delay slot. The interpreter then ran it to its end, thousands of instructions at some twenty times the cost: 29% of Killzone's VU1 instructions, 5% of Downhill Jam's.

- **The interpreter takes it to the next block** and compiled code goes on from there, as VU0's programs already did (`Vu::run_here`, `interpret_to`). Not with an XGKICK's packet still to send, which blocks do not expect; and one instruction at least, as a program may stop at the very start of a block.
- **Places are learnt together** (`Start::jumps`, `VuJit::learn`). Each jump's target had the program compiled again, one at a time, and a game that changes its microcode learnt them again for each version. A version now starts with the places the others found, where micro memory has the same instruction. Killzone compiles 318 programs in 3 seconds instead of 847, Tekken 5 30 instead of 87. The place reached after a branch in a delay slot is learnt too.
- **SIGNAL.** Downhill Jam waits on 15 interrupts a frame that VU1's work raises, and the EE waited for that work 64 slices (0.1 ms of the console's time) after queueing it (D187). VU1 runs some 177,000 instructions between two, far longer. It is 256 slices now, 0.4 ms, still well under the frame that broke Proving Ground (D179).
- **Checks.** 30 games end in the same state with VU1 interpreted and as before the change (the SIGNAL's delay aside), and 20,000 random programs too. The pictures are the same.
- **Measured**, frames per second, Firefox and Chromium: Tekken 5 59 → 69 and 63.5 → 77.5, Downhill Jam 31 → 40.5 and 34.5 → 44 (of which the SIGNAL's delay 10%). Killzone's VU1 time 12.3 → 11.7 ms in Firefox; it waits elsewhere. The other games are the same.

## D288. The footer does not say for which processor the desktop app is

It named x86-64 to a computer with an ARM processor (D260). Firefox says `x86_64` on every Linux since version 123, to tell websites less, and nothing else it says gives the processor away. The link leads to a page with both builds anyway: the footer now says "for Linux (x86-64 and ARM64)" to every Linux, and Chromium's hints are no longer asked.

## D289. Net Yaroze games have a tab of their own under the PlayStation's, with pictures taken from them

The box of D266 mixed them, once ticked, with the games that were sold, in a table made for those: no cover, no year, no genre, and "Unknown to Redump" on each.

- **A tab under the PlayStation's**, "Net Yaroze" next to "Official releases", on the website and in the desktop app, there when the library has such games. (It first stood next to the consoles' tabs, as if it were a console; the PlayStation's tab counts both.) It shows pictures side by side, each with its title and author, and is searched, filtered and sorted by these. The official releases never list them: a search no longer covers both.
- **Redump is not mentioned** on their pages, nor is their dump checked there: it lists what was sold. Net Yaroze discs it does list (a magazine's) keep all that. Their titles are not looked up on Wikipedia either, unless a YAML file says where: "Pong" or "Snake" found other games.
- **The author comes from the file's name**, "Pong (Nick Slaven).exe". The programs do not say.
- **The pictures are the games' own.** Nobody collects any. Each game runs for 45 to 54 seconds of its time without a screen, with Start, Cross and Circle pressed in turn from the fifteenth second on to leave titles and menus. Of a frame in twenty, the one with the most to see is kept: the most places of the screen with something drawn, and the most colours. Of a collection of 443, 440 have one, most of the game being played; the three others do not run.
- **The BIOS's shell is skipped** for this, for discs as for programs (D261, `System::set_skip_shell`): the best frame was otherwise its logo at times, and one disc did not start with OpenBIOS. OpenBIOS runs them all, so no console's BIOS is needed.
- **When**: the server takes them in the background, one at a time, some 5 seconds each, once (`TEXEL_PREVIEWS=false` to do without); the app, which may show a few of hundreds, as they are looked at, two at a time. A game that would bring the server down is marked before it runs, and not tried again.

## D290. Uploads go ahead of a batch, and together

Grand Theft Auto: Liberty City Stories was at 45 frames per second in Chromium against 60 in Firefox, with every worker idle part of the time: the card was the limit. It sends some 900 small textures a frame, each with its CLUT, always to the same place, and draws a few triangles with each. The card got 6,700 pieces of work a frame, most of them of a few pixels, and it takes about as long to go from one to the next as to do one.

- **An upload goes ahead of the open batch** when nothing drawn in it so far reads or writes the memory (`Batch::lets_ahead`), local copies too. Before, any upload ended the batch.
- **A CLUT's place written again does not end it either.** The batch's CLUT loads so far are done first (`Batch::load_cluts`): each load has a slot of its own, so what is already drawn keeps its colours.
- **Uploads one after the other are one dispatch** (`Uploads`), as long as they write different blocks of 256 bytes: their order cannot matter then. Each group of 64 pixels finds its upload in a table.
- **Draws past the buffer's width conflict with one another** (`Written::wide`). A pixel there is another one's, a row of pages down, which another thread draws. Two such draws could already land in one batch and be drawn in the wrong order; the larger batches made it show, in Liberty City Stories (39 pixels).
- **Checks.** GS memory after 20 frames is the same as before in 34 games. New tests: a CLUT sent before each of 40 sprites (one batch), uploads over each other in several formats, draws past the width (fails without the fix).
- **Measured**, frames per second, Firefox and Chromium: Liberty City Stories 60 → 64 and 45 → 57 (the GS worker 15.7 → 9.0 ms a frame in Firefox). The other games are the same. Batches a frame: SSX on Tour 69 → 38, SSX 94 → 60, Tony Hawk's Pro Skater 4 55 → 48. In Liberty City Stories their number stays (913), but the card gets some 3,000 dispatches a frame instead of 6,700.

## D291. A look at the GS's FIFO does not wait for VU1

SSX on Tour and SSX look at the GS's CSR in the middle of a frame, for the bits that tell whether its FIFO is empty. CSR also has SIGNAL and FINISH, which VU1's data may write, so the EE waited for all of VU1's work first: 3.7 ms a frame in SSX on Tour.

- **The next instruction tells** (`Ee::csr_load`): when a load of CSR is followed by an ANDI over the same register whose mask has neither bit, nobody sees them. They read as 0 and VU1 is not waited for. Only while their interrupts are masked.
- **The same everywhere**: it depends on the code and IMR alone, not on where VU1 runs, so a room's members and the interpreter agree.
- **Checks.** 34 games, 4 seconds each: the machine's state is the same every second as before the change, with the EE and VU1 interpreted, and with VU1 on its own thread; and with no wait skipped, but for Metal Gear Solid 2, which differed there before. A new test.
- **Measured**, frames per second, Firefox and Chromium, with D290: SSX on Tour 48 → 54 and 52.5 → 60. SSX's race makes the same look, but reads the depth buffer back right after and waits there instead: 44.5 → 45 and 48 → 48.5. SSX 3 was not timed.

## D292. 65,536 divisions remembered

The exact divider takes some 80 ns a division, and remembers results (D182). Of Downhill Jam's divisions 48% were among the last 4,096, 84% are among the last 65,536; of Pro Skater 4's 66% and 70%. The cache takes 768 KB a thread instead of 48. Square roots keep 4,096.

- **Measured**, frames per second, Firefox and Chromium, with D290 and D291: Downhill Jam 41 → 45 and 44 → 48.5 (in Firefox, 42 without this change). Its VU1 takes 14.4 ms a frame instead of 16.2 in Firefox. In Pro Skater 4, where the larger cache finds little more, VU1 takes 0.3 ms longer, without an effect on its frame rate.
- **What is left there.** Its 13 waits a frame for VU1 each end with a SIGNAL the game answers with its next piece of work: none can be spared.

## D293. The picture shown is blended with the background

Between its first logo and its title, Jak and Daxter showed a jungle without ground, rocks or trunks for a second and a half, and for much longer on a slow computer. The scene is not at fault: the game draws it while a level loads, with the screen black.

- **PMODE's merge circuit.** The console shows read circuit 1 over BGCOLOR (or circuit 2), by PMODE's ALP or by each pixel's own alpha (GS User's Manual, 5.2.3). Games fade the screen or hide it so. Jak sets ALP to 0. We only looked at which circuit was on. `Privileged::shown` now says what is shown, for the software GS and the card alike.
- **Not blended: two circuits with each other.** Games show the same buffer a line apart there, to soften an interlaced picture. As before, the second is shown alone, sharper. With both on and SLBG set, the first over the background, as the manual says; no game seen does it.
- **Checks.** PCSX2 is black at the same moment (the scene is there at 0 to 1 of 255). Of 281 saved states, those with circuit 1 alone have ALP at 0xFF, which changes nothing, but for 11 at 0xE5 or 0xE6, shown a tenth darker now. Tests: the formula, and the card against the software GS in four formats.

## D294. Triangles that read their own pixels stay in one batch

Jak and Daxter counts the faces of its shadow volumes in the frame buffer's alpha: hundreds of triangles over one another, each with the frame buffer as its texture, a texel a pixel. For the card each read what the one before wrote, so each took a batch and a copy of the memory of its own: 600 a frame under the first logo, 2,725 in a scene of the introduction.

- **Each pixel reads only itself there**, in order, as with rectangles before (`is_own_pixel`). `is_own_triangle` sees it at the three vertices: unfiltered, the same Q, and the texel within the vertex's pixel. In between it can only be the same.
- **Checks.** GS memory is the same as before in 27 scenes of 20 games, and through Jak's introduction (15 moments). A new test: 60 such triangles in one batch, the same as in software; a texel aside, or filtered, they are not taken for it.
- **The card's time**, natively, ms a frame (batches):

| Scene | Before | After |
| --- | --- | --- |
| Jak and Daxter, first logo | 6.9 (604) | 0.8 (54) |
| Jak and Daxter, introduction, the creatures | 29.2 (2,725) | 4.9 (207) |
| Ratchet & Clank 2 | 6.3 (573) | 1.3 (31) |
| Ratchet & Clank 3 | 15.0 (1,559) | 4.8 (82) |
| Ratchet: Deadlocked | 15.0 (1,627) | 3.9 (91) |
| Jak II | 6.5 (310) | 4.7 (133) |

- **Frames per second**, Firefox and Chromium: the creatures 36 → 41.5 and 33 → 46. Elsewhere the emulation worker is the limit on a fast desktop and nothing changes (Ratchet & Clank 3: 44 and 49 before and after), but the GS's worker has 1 to 3 ms less to do, and a slower card has up to nine times less.

## D295. Firefox on Linux: pictures are copied where the driver cannot wait for them

On a laptop with Apple's graphics (Mesa's asahi driver), Firefox showed WebGPU pictures torn along the browser's own tiles of 1024x512, with blocks of pink. Texel's drawing is not at fault.

- **The cause**, from Firefox's source: a canvas in the preferred format (BGRA) is handed to the compositor as the card's own memory, before the card is done with it. The compositor waits in OpenGL for WebGPU's work (`GL_EXT_semaphore_fd`), and where the driver has no such extension, it shows the picture without waiting. Mesa 26.3 has none for asahi; its next version does.
- **The way around it.** That path is only for BGRA. A canvas in RGBA (`picturesCopied`, canvas-format.ts) makes Firefox wait for the picture and copy it. No preference has to be changed.
- **Only where needed.** The copy costs little at 640x448, but Nightfire, as fast as it goes, fell from 108 to 88 frames per second at 2800x2100 (the browser's preference, same build). WebGPU does not name the card in Firefox, but WebGL tells its family: AMD's, Intel's and NVIDIA's keep the shared path, a card Firefox does not know ("Generic Renderer") gets the copy. Other browsers and systems are left alone.
- **Checks.** With the browser's preference set to copy, the pink was gone on that laptop. In a Firefox window on an AMD card, both formats give the same colours, and Firefox says it dropped the shared path for the second. Then with this version and the preference back as it was: no pink either, and games as fast.

## D296. Jak and Daxter's title: three things the emulation worker did too often

The title screen ran at 42 to 45 frames per second in Firefox, on a fast desktop too. The emulation worker is the limit, at 22 to 24 ms a frame; VU1's and the GS's have 13 to 16, and the first never waits for them. The EE runs up to 4.8 million instructions a frame there, all of them the game's drawing.

- **A wait remembered too long.** The IOP's last wait is watched for: compiled code stops where it began, and some ten instructions a slice run one by one. The title kept one from its loading, met twice a second, and paid for it in half its slices: 32,000 instructions a frame. It is now forgotten after 1,024 slices without a wait (`WATCHED`), a tenth of a frame, and found again by the usual looks.
- **The scratchpad's DMA in one piece.** Channels 8 and 9 moved a quadword at a time, looking for compiled code under each. Jak moves 140,000 a frame, in runs of 90. Each run is now one copy, up to the scratchpad's end or memory's, and the code looked for once a line of 64 bytes. Interleave mode and the memory FIFO's ring go one at a time as before.
- **VU0's programs started directly.** Jak starts 21,000 a frame (VCALLMS), of 24 instructions each. Each went through the interpreter's dispatch, the search for its compiled version, the choice by sticky flags and the look at whether it waits. `Vu::ready` now asks once whether all of it has nothing to do, and the program is called. When it has, all goes as before.
- **Measured**, frames per second (the emulation worker's ms a frame), medians of three runs, old and new alternated:

| Scene | Firefox before | Firefox after | Chromium before | Chromium after |
| --- | --- | --- | --- | --- |
| Title, 36 s in, the heaviest for the IOP | 43 (22.6) | 46.5 (20.7) | 49 (19.9) | 55.5 (17.5) |
| Title, 52 s in | 43.5 (22.3) | 46 (20.9) | 50 (19.5) | 53.5 (18.3) |
| Title, 58 s in | 57 (17.1) | 60 (16.3) | 66 (14.7) | 69 (14.0) |
| Introduction, the creatures | 48 (20.3) | 52.5 (18.5) | 56.5 (17.4) | 62 (15.8) |
| Jungle, in play | 60 (16.3) | 63 (15.4) | 67 (14.5) | 73 (13.4) |

- **Elsewhere**: Kya, Colin McRae Rally 2005 and R-Type Final stay within the noise. Instructions run natively, all threads: Jak's title 4% fewer, SSX 3 2.5% fewer, Colin McRae, Kya and Pro Skater 4 within 0.3%.
- **What is left there.** Of the emulation worker's time in Firefox: the EE's own blocks some 35%, VIF1's lists and the DMA 18%, the IOP 18%, VU0's programs 10%. VU1's worker runs the game's own programs, the GS's reads vertices: neither has a line that stands out. Heaviest, the title is still 7% short of 50 in Firefox.
- **Checks.** The machine's state is the same each second in 34 scenes of 21 games, three ways each: VU1 at once, VU1 on its own thread, VU0 interpreted. Tests: the scratchpad's DMA round the ends of memory and with the low bits of addresses set (it passes with the old loop too), and a wait long over, forgotten.

## D297: two players on one screen (2026-12-31)

- **What there was.** On the website a second gamepad already played as player 2, without saying so; the keyboard was always player 1's, so one gamepad and a keyboard made one player. Gamepads were numbered by their order among those connected: when player 1's dropped out, player 2's became player 1. The desktop app did the same.
- **The Players panel** (the player's toolbar, both consoles, discs from the server or from this computer) shows the two players with the devices each plays with, and gives any of them to the other: the keyboard with the mouse, each gamepad. Two devices may play as one player. It takes over the toolbar's gamepad button, with each gamepad's layout, and on the PlayStation each player's Analog button.
- **Players keep their gamepads** (`Seats`): a gamepad takes the first player without one when it comes, and keeps it. One that drops out does not move the others, and gets its player back if nobody took its place. The picture says for a few seconds which gamepad came or went, and whose it is.
- **Not remembered from one game to the next.** A gamepad left to player 2 would not play the next game for one player, with nothing to say why. Each game starts with the keyboard, the mouse and the first gamepad for player 1, the second gamepad for player 2.
- **In a room**, nothing changes: one person a computer, whose keyboard, mouse and first gamepad play the controller they hold. Rumble was wrong there: the first gamepad shook for the console's first controller, whoever held it, so that a guest on the second felt the host's. It now follows the controller held here, and those who only watch feel nothing.
- **The toolbar's Analog button** is the keyboard's player's, as it says what WASD does; a gamepad's Home button is its own player's.
- **The desktop app** keeps players the same way (`pads.rs`), says the same when a controller comes or goes, and has the choice in the pause menu's settings, with an Analog button a player. `Settings::ports`, a kind of controller for each port, had no control in the application and is gone.
- **Checks.** Headless Chromium with made-up gamepads, 54 checks over both consoles, on what the page sends to the emulator: the usual players, a gamepad given, players swapped, one dropped and back, a third, an unknown one, its set-up, Home, rumble, a room begun and over. A unit test of the application's players, and the application in a virtual desktop with two virtual controllers. Not tried with two real ones.
- **Left out**: the multitap, for three players and more.

## D298: the PlayStation's compiler, smaller blocks (2026-12-31)

- **What it is.** The R3000's blocks, which PlayStation games and the PS2's IOP run on, got what D280 gave the EE's. A way out only says where to and how; the registers, the cycles and the jump to the next block are written once, at the block's end. An instruction that ends the block in the interpreter is handed over at one place too.
- **More is compiled**: ADD, ADDI and SUB (the interpreter takes over when they overflow), the multiplier's and divider's instructions, with their waits.
- **On the PlayStation**, the cycles known when compiling are added up then, no longer instruction by instruction; the CPU's cycles are kept as a difference to the pending ones; RAM is tried first, then the scratchpad.
- **The second copy of the registers**, which only the save states' format needed, is gone. The format is the same.
- **Measured**, milliseconds a frame of emulation without drawing, medians of three runs, old and new alternated:

| Game | Firefox before | Firefox after | Chromium before | Chromium after |
| --- | --- | --- | --- | --- |
| Spyro | 4.25 | 2.93 | 3.72 | 2.78 |
| Tekken 3 | 5.24 | 4.53 | 4.91 | 4.33 |
| Crash Team Racing | 5.13 | 4.46 | 4.66 | 4.19 |
| Crash Bandicoot | 3.31 | 2.94 | 3.04 | 2.82 |

- **The PlayStation 2** gains little: Jak's title 2.4% in Firefox and 1.9% in Chromium, Pro Skater 4 1%, others within the noise. Natively 0.4 to 1.1% fewer instructions, but Pro Skater 4 takes 3.9% longer, as it does with the IOP interpreted, where none of this runs: probably where the program's loops land in memory.
- **Tried and dropped**: one function a module for the instructions a PlayStation block goes on after (I/O loads, the GTE's): nothing in Firefox, 1 to 2% slower in Chromium.
- **Checks.** The PS2's state is the same each second in 13 games, the IOP compiled and interpreted; four PlayStation games end with the same checksum. A new test runs random programs, compiled and interpreted, on both machines (`crates/native-jit/tests/r3000.rs`); it runs until compiled code has run enough, as an unoptimised build compiles late.

## D299: VIF1's small lists taken many at a time (2026-12-31)

- **What it is.** 007: Nightfire's outdoor views are held back by the emulation worker, not by VU1's or the GS's. The game sends VIF1 12,600 DMA tags a frame, 9,000 of them pointing to a few quadwords elsewhere in memory. Each went through the general way: 17% of the worker's time, in instructions, not in waits for memory.
- **Tags with at most 32 quadwords are taken in a loop of their own** (`Bus::vif1_tags`): CNT, NEXT, REF and REFS without the IRQ bit, from RAM. The channel's registers are written once at the end, and the words queued for VU1 in one go. A stall, or path 3 let go, ends the loop at that tag, with the registers as they would be there.
- **An UNPACK that is only counted** (VU1 in its thread), whose data is all there, is done in one step (`Vif::counted`). The first half of a tag's quadword goes to VU1's thread as two NOPs, so that its words stay in one run.
- **Measured**, the emulation worker's milliseconds a frame, medians of three runs, old and new alternated:

| Scene | Firefox before | Firefox after | Chromium before | Chromium after |
| --- | --- | --- | --- | --- |
| Castle view | 13.30 | 12.30 | 11.20 | 10.62 |
| Road | 13.20 | 12.26 | 11.30 | 10.72 |
| Gate, before the guards | 12.00 | 11.36 | 10.20 | 9.92 |
| Gate, guards firing | 11.38 | 10.83 | 9.96 | 9.40 |
| Skyrail arena | 6.41 | 6.33 | 6.21 | 6.32 |

- **Elsewhere**: Kya 6.5% faster in Firefox and 7.5% in Chromium, Colin McRae Rally 2005 1.1% and 2.7%; Ratchet and Pro Skater 4 within 1%; Jak 1 2.1% slower in Firefox and 1.7% faster in Chromium, taken for noise.
- **Tried and dropped**: leaving out the search for the GS's signals in UNPACKed data gained nothing. The IOP in a thread of its own is slower here too, as in D143.
- **Checks.** The machine's state is the same each second in 13 games and three scenes of Nightfire, with VU1 in its thread or not, the IOP compiled or interpreted. D282's random lists test the loop, a new test compares counted UNPACKs with the general way.

## D300: more consoles than two, by brand (2026-12-31)

- **What it is.** The library lists twelve consoles: Sony's (PlayStation, PlayStation 2, PSP), Nintendo's (NES, Super Nintendo, Nintendo 64, GameCube), Sega's (SG-1000, Master System, Mega Drive, Saturn, Dreamcast). A button in the header chooses the brand; its consoles are the tabs of the Games and BIOS pages. The ten new ones are listed only: no emulator, no Play button, no memory cards.
- **Two types.** `Console` stays what it was, a console Texel emulates; `Platform` is any console the library holds. Code that plays asks for a `Console`, so a console without an emulator cannot reach it by mistake.
- **Installed desktop apps keep working.** They read the server's list whole, and one unknown console would make them lose all of it: `/api/games` and `/api/bios` answer the emulated consoles, and the website asks for the others.
- **Redump for discs, No-Intro for cartridges.** Redump catalogues discs only, No-Intro cartridges. No-Intro's site refuses programs, so its lists come from libretro's copy, which is not as complete: it leaves out many prototypes and homebrew games, and every BIOS. What it lacks is said not to be in the list, not to be bad; BIOSes are unchecked. It is also a second list for the PSP, with 244 discs Redump's lacks. The Saturn's and Dreamcast's BIOSes are told by MAME's checksums, the GameCube's by Redump's.
- **Cartridges are told by their CRC-32**, which a zip records: nothing is decompressed, and 16,302 of them, on a network share, are scanned in 3.5 s. It is weaker than the SHA-1 discs get, and enough to tell a dump, not to prove one: a zip damaged since would not be noticed. Their genre, companies and year come from libretro's lists, by the same number.
- **One row a title.** 6,489 NES files are 2,114 releases, 265 prototypes and demos, 1,926 homebrew or pirated games. The version shown for all is one No-Intro knows, with the fewest marks of a later edition, from Europe before America before Japan. A game that was sold without a licence is a release.
- **Lists fetched as they are shown**, compressed (the NES's: 2.3 MB, 214 KB sent), 150 rows at a time. Descriptions are looked up as a game's page is opened, not beforehand: Wikipedia would refuse thousands of requests. The page waits 1.5 s for them, then is shown and asks again.
- **Icons of our own** for the brands (four shapes, a directional pad, a ringed planet): the companies' logos are trademarks.
- **RVZ and WIA** images keep a disc's content, not its bytes: identified by the header they hold, and marked as converted, not verified.
- **Checks.** Against a real library: all 20 discs identified, and the 77 Saturn and Dreamcast tracks up to 400 MB match Redump; larger tracks and the PSP's images were not hashed. 98% of the NES's releases match No-Intro. Headless Chromium on a made-up library (brands by mouse and keyboard, tabs, both pages for discs and cartridges, a phone's width, a visitor) and on the real one. Not tried in Firefox.

## D301: a refused look-up is not an answer (2026-12-31)

- **What went wrong.** When Wikipedia refused a search (429) and IGDB answered, IGDB's answer was kept for 30 days as if Wikipedia had nothing. IGDB was asked for one game and taken at its word: a multiplayer mod for The Wind Waker, the cancelled Super Mario 64 2 for Super Mario 64, The Lost Frontier's page for Daxter.
- **Refused is partial.** What IGDB says is shown, not kept, and the game is looked up again 15 minutes later at the earliest. Details kept from Wikipedia before are shown rather than IGDB's alone.
- **IGDB's answers are compared by name**: twenty are asked for, with the other names each goes by, and compared as articles' titles are (a number the title lacks rules a sequel out). Mods, forks, updates and downloadable content are left out. When none matches, there is no IGDB page rather than another game's.
- **Kept details correct themselves.** IGDB's name for the game is now kept with its page. Details with a page and no name date from before: they are shown, and looked up again, one game at a time.
- **A disc's page waits 1.5 s for them**, as a cartridge's did (D300), then shows what was kept and asks again.
- **Checks.** Unit tests on answers made up in IGDB's format, with the games above. Not tried against IGDB itself, which needs a login.

## D302: the Game Boys (2026-12-31)

- **Three more consoles of cartridges**, listed as D300's are: Game Boy, Game Boy Color and Game Boy Advance, among Nintendo's in the order they came out. No emulator.
- **Their boot ROMs** are on the BIOS pages, from the files No-Intro names `[BIOS]`.
- **"No description found" was said when Wikipedia had refused** (429). The page now says that it did, and that Texel tries again.
- **Checks.** On a real library: 2,180 Game Boy and 2,464 Game Boy Color games, 1,370 and 1,356 releases by title, all but two of each known to No-Intro. The Game Boy Advance was not tried with files.

## D303: the Game Boys' core (2026-12-31)

- **One core for the Game Boy and the Game Boy Color** (`crates/gb`), as they share the processor, the sound and most of the picture. Not in the website yet.
- **An interpreter only.** The processor runs at 4 or 8 MHz: natively, games run 11 to 33 times faster than the console with a dozen side by side. No compiler, no graphics card.
- **Time goes by at each access to memory**, for everything else in the console, and the picture is drawn dot by dot through the console's two queues of pixels: what a game changes in the middle of a line shows from there on (Prehistorik Man, the pictures of Alone in the Dark).
- **No boot ROM needed.** The registers, the sound, the video memory and the colours are as it leaves them; with one, the console starts by it.
- **Cartridges**: without a chip, MBC1 (several games in one included), MBC2, MBC3 with its clock, MBC5, HuC1 without its infrared. Others are refused with the chip's name. Some headers are not believed: "no chip" on a ROM larger than such a cartridge can hold (prototypes), and MBC1 on the demos of Pokémon Gold and Silver (1997) and of Zelda: Link's Awakening DX.
- **The battery's data as other emulators keep it**: the RAM, then the clock's registers and the time, so that saves can come and go.
- **Test ROMs in the repository.** `crates/gb/tests/roms/roms.zip` (600 KB) holds the suites of c-sp/game-boy-test-roms that have a licence allowing it; Blargg's and the MBC3 tester have none, and run from an unpacked copy. CI downloads nothing. Renovate raises `version.txt`, which fails the tests until `update.py` has made the archive again: Renovate cannot do that itself. What fails is listed in `failing.txt`, with why; another result fails the test.
- **Checks.** 255 of the 379 tests in the repository pass, 270 of 397 with the others: all of Blargg's but the sprites' memory corruption, all of Mooneye's but one, both acid2 pictures. The others are single cycles in the sound's debug registers and registers changed in the middle of a line on a Game Boy Color.
- **A real library**: 4,655 files, each played for 40 seconds with Start and A pressed now and then, and those that showed nothing for a minute again. Every released, licensed game with a chip we emulate gets to a picture (told by the tool; a few dozen were looked at). What does not: about 60 unlicensed cartridges with chips of their own, a few prototypes (Mythri, Primal Rage's beta, Tyrannosaurus Tex), service tools.

## D304: a player for consoles without discs or memory cards (2026-12-31)

- **Nothing new to see.** The player's page and its worker supposed a PlayStation: a BIOS, a disc, two memory cards, sticks, WebGPU. The Game Boys have none of these. This makes room for them; they are not played yet.
- **Two kinds of console in the web app's types**: those with discs, memory cards and a BIOS (`DiscConsole`: the PlayStations), and all those Texel emulates (`Console`). The memory cards, BIOS and local disc pages take the first only, so that the compiler refuses a Game Boy there.
- **Asked of a table, not of a name** (`consoles.ts`): the sound's rate, the frame rate, the sticks, WebGPU.
- **One player's page** (`playerPage` in `main.ts`) for the three there were (a PlayStation game, a PlayStation 2 game or a console alone, a disc from the player's computer), which repeated the bar, the room's chat, the locks and the controls. Each adds its own buttons, panels and notes.
- **The worker starts each console in a function of its own**, and holds it as a `Machine` (`machine.ts`), whose discs, cards, sticks and enhancements are optional.
- **Along the way**: a code chosen while the game still loads waits for it rather than being lost.
- **Checked by playing** the same things before and after in Chromium, on a real server: two PlayStation discs with a change of disc, a PlayStation 2 game, both consoles alone, a disc from the computer as a user and as a visitor, a room of two, save states, WebGPU on and off, and a program that writes to a memory card. The same bars, notes, pictures and messages.

## D305: Game Boy and Game Boy Color games play on the website (2026-12-31)

- **What there is**: a Play button on the games of both consoles, for signed-in users; keyboard and gamepads, sound, fast forward, full screen. Cartridge saves and save states come next: until then, the pages say that what a game saves is lost on quitting.
- **A module of its own** (`crates/web-gb`, 120 KB), loaded only for these games, with the same calls as the PlayStations'. The page still sends a PlayStation controller's buttons; the module takes them by their place under the thumb: Circle (or Triangle) is A, Cross (or Square) is B. One player, so everything plugged in plays.
- **Colours of the old games**: the first Game Boy's greens unless another choice is made, greys, or a Game Boy Color's. The first two change while playing; the third is another console, chosen before the start.
- **A Game Boy Color's colours without its boot ROM.** That ROM chooses them from the sum of the title's letters, and from the fourth letter for 14 sums. We ran it in our own core over every sum and letter and kept the results as a table (`colours.rs`); an ignored test compares the table with the ROM again (`GBC_BOOT`).
- **The console's own start** (logo and chime) is a choice, when its boot ROM is in the library: the World version, not a prototype's or another device's.
- **Whole-number enlarging**: with 160 by 144 pixels, a picture stretched to any size has rows of unequal height. When sharp, it is enlarged by the largest whole number that fits, with a black margin; when smooth, it fills the screen.
- **No WebGPU**: there is nothing to draw at a higher resolution, and a frame takes 1 to 2 ms of the 16.7 available.
- **Refused by name**: a cartridge whose chip is not emulated says which one.

## D306: the Game Boys' saves, clock, save states and rewind (2026-12-31)

- **What a game saves in its cartridge is kept per user on the server**, in a table of its own (`cartridge_saves`), and put back at the next start. Memory cards stay the PlayStations': a cartridge's memory belongs to one game, so there is nothing to choose or to move.
- **Known by the ROM** (`rom-<CRC-32>-<size>`), as cartridges have no serial: the file may be renamed, moved or zipped. Another version of a game has saves of its own, as another cartridge would. Save states use the same key.
- **Sent when the game is done writing** (asked every two seconds), at the latest after about ten seconds of writing without a pause, as some games use this memory all the time; at once on pausing and quitting. A failed upload is tried again.
- **A save that cannot be read stops the start**, with the error: started without it, the game would soon write a new one over it.
- **The cartridge's clock shows the world's time** (`saves.rs` in `crates/web-gb`). The core counts the console's own time, which keeps it exact and repeatable; the module moves the clock forward after a pause, or a day away, and holds it during fast-forward, which would otherwise make days pass.
- **A save state loads on either console**: one made on the first Game Boy, loaded while the game runs in a Game Boy Color, brings its console with it. The choice of colours is a choice of console, and changing it should not lock states away. Loading an old state also brings back the cartridge's memory of then, as in other emulators.
- **Rewind**: held down (the button, Q, or a gamepad's left shoulder, which these consoles do not have), the game goes back at three times its speed, up to a minute. A state is kept ten times a second, whole: 30 to 230 KB each, 48 MB at most (so less than a minute for the games with the most memory). Nothing is compressed, as it costs nothing noticeable. It also undoes a state loaded, or a reset, by mistake.

*Revisit when* rooms come to the Game Boys: rewind and the world's time have no place there (the members must compute the same).

## D307: a cartridge's save as a file (2027-01-01)

- **On the game's page**: the save downloaded, replaced by a file, or deleted (a second click confirms). The PlayStations have the same for whole memory cards, on the Memory cards page: there a save belongs to a card, not to a game.
- **The format is the one other emulators read** (`.sav`: the cartridge's memory, then its clock), which is how it is kept already: nothing is converted.
- **A file that cannot be the game's is refused when chosen**, by its size: a wrong one would stop the game from starting. The game's own WebAssembly module checks it (`checkSave`), as it knows what the cartridge holds; a game without a battery says that it saves nothing.
- **For any cartridge**: the server's side knows no console. The page asks the console's module.
- Replacing and deleting are in the activity log, as changes to memory cards are; what the game itself saves is not.

## D308: every Game Boy release played, and the picture drawn faster (2027-01-01)

- **Each of the 4,655 files of a full set (2,184 Game Boy, 2,471 Game Boy Color) played for a minute**, with buttons pressed now and then, by `cargo run --release -p texel-gb --example survey`; the old games a second time in a Game Boy Color. Half-way, each goes on from its save state in two more consoles, which must end up alike: all did.
- **No licensed release crashes or stays blank**, but for the 18 files whose chips are not there yet (HuC3, Game Boy Camera, MBC7, MBC6, TAMA5), which say so. What stops or shows nothing is unlicensed, with chips of its own, or a prototype (Mythri, Tyrannosaurus Tex, a beta of Primal Rage). The survey tells crashes, blank pictures and silence, not a wrong colour or a wrong note.
- **A channel that is on gives a level even when silent**, so that changing the volume is heard: Chessmaster speaks that way, and was silent. The level comes and goes over some 16 ms, so that turning a channel on or off does not click. It is kept at the end of save states; older ones, without it, still load.
- **The picture unit advances many dots at once when nothing else can notice** (`Ppu::pass`): at the quiet end of a line, between frames, during the sprite search, and while drawing away from the line's end. A frame takes 18 to 27% less time for old games and 7 to 13% less for Color ones, in Chromium and Firefox; the heaviest games need 1.4 ms of the 16.7 there are. Checked on every file, 15 seconds each: the console ends in the same state to the byte. No compiler for the processor, then: the picture is most of the work, and there is time to spare.

## D309: cartridge games from the player's computer (2027-01-01)

- **Who plays what**, as on the PlayStations: signed-in users have the server's library, and may add games of their own; visitors, when they are allowed, play their own only. Visitors now see the brands and consoles Texel plays, not those it only lists.
- **"Add games from this computer…"** takes ROMs or zips of them, several at once. Nothing is sent to the server but the ROM's checksum, for its name, description and pictures (`/api/catalog/{console}/rom-…`).
- **The ROM itself is kept in the browser** (IndexedDB), unlike a disc image, which is read from the player's file as the game runs: a cartridge is a few megabytes at most, and plays again without being chosen again. "Forget" removes it with what was saved here.
- **Saves and save states**: on the account for a user, in the browser for a visitor. A user's are under the same key as the library's (`rom-<CRC-32>-<size>`): the same game added from a computer goes on from the same save.
- **Written for any cartridge**: a console of this kind has a list of file name endings (`local-rom.ts`) and a worker, and nothing else here.
- **Along the way**: libretro's "Nintendo ???" as a developer is read as "Nintendo", and a name made of question marks as none.

## D310: the Game Boys' rare cartridges, Super Game Boy, printer, codes (2027-01-01)

- **The last chips of released games**: HuC3 (with its clock), MBC6, MBC7 (the cartridge that feels how it is held), the Game Boy Camera, TAMA5 (its calendar), MMM01 (collections of games with a menu) and the infrared of HuC1 and of the Game Boy Color. All 18 files refused until now play. Their saves are laid out as other emulators' where there is a custom (the clock behind the memory).
- **The Super Game Boy is a third console** (`Model::Sgb`) rather than an effect on the picture: games look for it with its two controllers and send it packets through the joypad's port, which `sgb.rs` reads (palettes, colours by square, the frame, masks, up to four controllers). The picture becomes 256 by 224 once a game has sent its frame. What a game sends to the Super Nintendo itself (sounds, programs) is ignored. Of 687 licensed games with something for it, 683 play and 634 show their frame within a minute.
- **A packet given up in the middle is forgotten**: Pokémon Gold sends one of these first, and would be taken for the start of the next.
- **Save states stay loadable**: what is new comes behind the format there was, in a part older states do not have.
- **Cheat codes are typed by the player** (Game Genie, GameShark) and kept with the game in the browser, off when it starts, as the PlayStation's. Game Genie's change the ROM the console reads, not the one that is kept.
- **The printer's paper comes out on the page**, to be downloaded as a picture. **The camera** is the computer's own, asked for by a button; without it, a light in a dark room.

## D311: one layer for the cartridge consoles, and the link cable (2027-01-01)

- **`crates/cartridge` is what surrounds any cartridge console**: saves and when to send them, the clock, going back, the states a room goes back to, and a second console. Each console is a small adapter (`Core`). The browser's module (`crates/web-cartridge`, in place of `web-gb`) and the desktop app use the same. One module for all of them: 230 KB with the Game Boys alone, which is not worth splitting.
- **Linked consoles run in one process** (`texel_gb::link`), in step to the instruction, and pass whole bytes at once: no game notices, and nothing waits for the network between two bits. Sending the cable's bytes between computers instead would make each byte take a round trip, which games do not survive.
- **In a room, every member runs both consoles**, as they run one PlayStation, with the same inputs, rollback included. Each sees and hears the console they hold; who holds none sees both, side by side.
- **A player brings a cartridge of their own**, and what they saved in it: the room's server tells everyone which game it is, they fetch it (or need the file, for a game that is not in the library), and its owner sends the host the save. The host plugs the console in between two frames and sends everyone the result. The save goes back to its owner only. So two people trade Pokémon from their own saves.
- **On one computer**, the same link gives two consoles side by side, for two players, or to trade with yourself. The same cartridge twice saves the first one only.
- **Save states and rewinding are off while two consoles are linked**, and codes are off in rooms: each would need every member's agreement.
- **A game in a room runs by its own time**: a cartridge's clock counts frames there, or the members' consoles would drift apart.
- **Checked** in Chromium: two-player Tetris between a user and a visitor; Pokémon Red and Blue linked between two visitors with their own files.

## D312: one page for saves, and consoles on one line (2027-01-01)

- **"Memory cards" is now "Saves"**: a tab for each console that plays, memory cards for the PlayStations, and for cartridge consoles one save for each game, with its cover, title, size and date; to download, replace with a file, or delete. Administrators see another user's, as their cards. Old links (`#/cards/…`) lead there.
- **A save is kept under its ROM's checksum and size**, so its title comes from the library, else from No-Intro's lists; one that neither knows is listed all the same.
- **Console tabs shrink with the window** to stay on one line, by what they hold (`--ems`, and container units), down to about 11 pixels; then they wrap.

## D313: the Game Boy Advance (2027-01-01)

- **`crates/gba`**: the whole console, interpreted, with the sensors and clocks that cartridges hold. All 3,559 files were played for 40 seconds each, and each went on from a save state in a second console half-way: nothing crashed, the states all matched, 3,395 files play plainly, and the others mostly wait for a cable or a second player, need hardware of their own, or are prototypes.
- **Texel's own start-up program in place of the BIOS** (`src/bios/bios.s`, 6 KB, built by `build.sh`): games call the BIOS all the time, for divisions, copies, waits and sound. It is a program for the console's processor rather than Rust functions, so that its calls take about the console's time, and interrupts and copies can land in the middle of one. It was written without reading Nintendo's: a copy of the real one was only run, to compare what calls return and how long they take. So no BIOS image is needed.
- **Two linked consoles do not skip their waiting loops**, or they would no longer be exactly in step. They cost more, which a desktop computer has to spare.
- **Codes are CodeBreaker's**, not encrypted (GameShark's and Action Replay's since D317).
- **L2 alone goes back in time on a gamepad**, as L1 is the console's own L button.
- **Sunlight is a slider** in the Accessories panel, and the stick turns the cartridges that feel turning.
- **Tests**: public test ROMs with licences are in the repository, updated by Renovate. 92 of 200 pass fully; most of the others look at single cycles when the processor, a copy and an interrupt want the bus at once. `failing.txt` holds what each gives, so that any change shows.
- **Speed**: 0.55 to 0.8 ms a frame on a desktop computer, natively, 1.4 ms at worst; 1 to 4 ms of 16.7 in the browsers.

## D314: the NES and Famicom (2027-01-01)

- **`crates/nes`**: every board that licensed releases use, and the commonest others; a ROM's header says which (files without one are not read). 2,546 licensed files were played for 36 seconds each: none is refused, and the nine or so that do not play need a keyboard or a machine of their own, or were altered for another emulator. Of the 3,948 others (prototypes, homebrew, pirated boards), 520 are refused by the number of their board.
- **The console's region** (60 pictures a second, or Europe's 50) is the header's where it has one, else the file name's. A save state of another region changes the console's, so that members of a room with other file names follow the host.
- **The picture chip listens from the first instant**, as on a Famicom: ignoring writes for a frame, as the American console does, left about 15 Japanese games blank.
- **Eight lines are cropped at the top and at the bottom**, which televisions hid and games left untidy; pixels are 8/7 as wide as high.
- **Cartridges that write to their own flash memory** save all of it in the `.sav`, but only the changed sectors in a state.
- **The light gun is the mouse**, plugged in from the Accessories panel. Two controllers, in rooms too. Game Genie codes.
- **Tests**: Holy Mapperel's ROMs are in the repository (zlib licence, updated by Renovate); the larger collections have no licence, and are read from `TEXEL_NES_TESTS` when it is set (171 of 175 pass).
- **Speed**: 0.5 ms a frame on a desktop computer, natively; 0.6 to 1.5 ms of 16.7 in the browsers.

## D315: cartridges in the desktop app (2027-01-01)

- **The desktop app plays cartridges through the same `texel_cartridge::Machine` as the website.** Consoles come from `Kind::from_name`, so a new one needs no code there unless it has colours to choose.
- **The pictures are shown by the PlayStation's renderer**, as a 24-bit picture in its video memory: no second renderer to keep.
- **A save is filed by the ROM's checksum and size**, as on the server, with a copy of what the server last had: that tells a save deleted there from one never sent. One not sent yet wins over the server's; one made before signing in gives way to it; the one set aside is always kept as a file.
- **The server's ROMs are fetched whole and kept**: they are small, and play offline afterwards.
- **Accessories and rooms**: `Machine::senses()` decides what the pause menu offers: the sun, the light gun aimed with the mouse, a second console on the link cable; tilting and turning follow the left stick. Rooms use the website's messages (D311), so the app and browsers play together. States, rewind and codes are off in rooms, as there. The printer and the camera stay on the website.
- **Fast forward stops at 8 times** for cartridges: an NES ran at 45 times.
- **A script's callback never leaves the script's thread**: requests carry a number instead. One was copied on another thread, which crashed the app once in a long while (older than this work).

## D316: the desktop app with controllers the system sees (2027-01-01)

Tried in a virtual machine with a Plasma session, the app as packaged, and controllers made through the kernel (an Xbox 360's, a PlayStation 4's).

- **Controllers plugged in while the app runs are found.** SDL learns of them in its event loop, which the app did not run: only those there at the start played, and one that dropped out never came back. The loop now runs in the controllers' thread, which starts SDL before sound does, as SDL wants it in its first thread. Its events are thrown away: the controllers' state is read, as before.
- **The screen stays on, and the computer awake, while a game runs**, as on the website: a controller is no activity for the system, which locked the screen in the middle of a game. `KSystemInhibitor` (KDE Frameworks 6.23) does it; the game's menu lets go.

## D317: GameShark and Action Replay codes on the Game Boy Advance (2027-01-01)

Most codes published for the console are for these devices: GameShark's (Action Replay's versions 1 and 2) and Action Replay's version 3, encrypted with a key each and written alike. D313 refused them, as nothing in a code says which device it is for.

- **Both keys are tried, and the one whose rows mean something is right**: a known kind of row, an address that exists and is aligned, a value no longer than it may be, nothing left over. Of random rows, 1 in 14,000 reads as GameShark's and 1 in 1,300 as Action Replay's. Of some 3,500 published codes of these devices, none reads both ways, so the player is not asked which it is; GameShark's reading comes first, as the surer. Codes given already decrypted are read too.
- **Tried on about 11,900 published codes** (5,300 of them CodeBreaker's). Those refused have blanks to fill in, are half of a code of two rows, or are encrypted CodeBreaker's. With one digit wrong, 1 code in 250 is still accepted as something else.
- **Codes may change the ROM** ("walk through walls"): a copy of it, put back as it was when the code is turned off or its condition no longer holds. Save states are told by the ROM as it was, so they load with codes or without.
- **Conditions** hold for the next row or two, for so many, or until an "else" or an end. They see the keys, so "hold L to..." works.
- **What is for the device only does nothing**: master codes, which hook it into the game, and the game's identity. Refused, and saying why: codes that wait for the device's own button, write to the console's hardware, or change the encryption.
- **The box for a code takes several lines**, as they are published; Enter adds it. A refused code keeps its reason when others are added.

## D318: lists of thousands of games (2027-01-01)

The page was slow with a few thousand games. Rows were already added 150 at a time as the page was scrolled; the time went elsewhere. Measured on the NES's 2,114 releases, scrolling 90,000 pixels in Chromium with its processor slowed four times:

| | Before | After |
|---|---|---|
| Covers fetched (1,059 of them) | 436 MB | 9 MB |
| Frames over 50 ms, of 150 | 88 | 1 |
| Elements on the page at the end | 18,544 | 2,723 |
| A letter typed in the search | 210 to 540 ms | 40 to 70 ms |

- **Covers in lists are small copies**, which the server makes the first time (JPEG, or PNG when a picture is see-through) and keeps in its cache: libretro's are 250 KB each, for 46 pixels. They cover 120 by 128 pixels, enough for screens of two dots a pixel. Browsers keep them a day. A game's page has the whole picture, as before.
- **Only the rows near the screen are on the page**, 40 at a time; the others are room as high as they were measured, so that the scroll bar stands for the whole list and nothing jumps. The columns have fixed widths, as a table otherwise measures every row again at each change.
- **The list is sorted once**, not at each letter typed, and what each game is searched by is worked out then too. The filters' choices follow once the typing stops.
- Left as they were: the lists themselves (1 to 2.3 MB, 90 to 210 KB compressed, in some 20 ms), and the Net Yaroze tab, whose pictures are shown large.

## D319: a game's page does not wait for its description (2027-01-01)

Descriptions were kept on the server all along, 30 days (a day for "nothing found"). But a page waited up to 1.5 s for one whenever there was none recent: the first time a cartridge was opened (only discs are looked up beforehand), and again once what was kept had grown old. Pages of games from the player's computer waited for the whole lookup, however long.

- **The server answers at once** with what it has, however old, and looks things up afterwards, for the next time: some 15 ms, where a first visit took 1 to 1.4 s. Only a game nobody looked up yet says its description is on its way; the page asks again and puts it in place, without drawing the rest again.
- **Lookups take turns**, and a game is looked up once however often its page asks: Wikimedia refuses bursts, after a handful of games.
- What IGDB says while Wikipedia refuses is remembered until the next try, as nothing waits for it any more.
- The desktop application asks once: for it (without `?wait=false`), the server still waits up to 1.5 s for a game nobody looked up.
- Cartridges are still not looked up beforehand: thousands of games, at several requests each.

## D320: two consoles, one cartridge (2027-01-01)

Hundreds of Game Boy Advance games let friends without the cartridge play: their console starts empty, waits, and gets a small version of the game over the cable. The second console on the link cable can now be such a one: "No cartridge" under Accessories, on the website, in rooms and in the desktop application. In a room, a visitor without an account, a game or a save can join that way. Nothing is saved on that console.

- **Our own start-up program does the waiting and the sending** (`crates/gba/src/bios/bios.s`), written from public descriptions of the protocol: no BIOS of Nintendo's is needed. Both transfers it has are there, over the multiplayer mode and the normal one; all the games of the library that ask the BIOS to send ask for the first, so a test program of ours (`crates/gba/tests/send.s`) covers both.
- **Nothing moved in it**: the new code comes after the old, and save states made before still load.
- **The cable's wires had to be right.** Games look at the shared data wire to know that the others are ready: it is up unless someone holds it down, so also while a console that just got its game has not opened its port yet. We had it up only once both were in the multiplayer mode: games that had sent themselves gave up there ("ERROR"). And the first console's input wire is tied to the ground by the cable, which tells it that it is the first.
- **In a room**, the second console is told as a cartridge with an empty name. The server takes it for Game Boy Advance games only.
- Played so far from one cartridge: Super Mario Advance (Mario Bros.) and ChuChu Rocket, up to play on both consoles; Mario Kart Super Circuit up to the choice of a track, Kirby: Nightmare in Dream Land up to the choice of a level.

Measured for three or four consoles: in a room every member runs them all. Two take 2.6 ms of a frame's 16.7 in Chromium's engine and 3.2 in Firefox's, on a fast desktop; four, as two pairs side by side, 5.3 and 6.4, in menus (one console alone takes twice as long in a race as in a menu). Correcting a guess of three frames would then take longer than a frame.

## D321: three and four Game Boy Advances on a cable (2027-01-01)

A Game Boy Advance's cable joins up to four consoles, and so does ours now: alone (each console played by a player of this computer, two rows of pictures), in rooms (each member links their own console, and sees and hears it), and in the desktop application. Any of them may be without a cartridge, for the games that send themselves. The Game Boy and Game Boy Color stay at two, which is all their cable takes.

- **No rollback from three consoles on.** Every member of a room runs all the consoles. In a Mario Kart race, four take 9.1 ms of a frame's 16.7 in Chromium's engine and 10.0 in Firefox's on a fast desktop (two: 2.7), which leaves no time to run frames again. The room then waits for every input, with a delay that follows the connections, and says so. The host's own choice comes back once fewer are linked.
- **A console goes by a number of its own** in the room, not by its place: one in the middle can go while another comes, and those after it move up with their players. The order inside the machine is the only one that counts.
- **Each who links a console holds its controller**, and no other; the third and fourth controllers exist only while consoles are linked. Inputs carry who holds them only when someone does, so rooms of two controllers send what they sent before.
- **The host may unplug anyone's console**, a member their own. When the host leaves, the next one goes on with the consoles that are there.
- **A change now also reaches members who are still loading the game.** They kept the state from before it, and were put right two seconds later, when the machines were compared. Seen as rooms go in and out of rollback just when a console is linked; the browser also dropped a change made while an earlier state was being packed.
- **A change of game says whether rollback is on** again, and a browser that gets a state before the cartridge of a console just linked waits for it (up to ten seconds), as the desktop application did, rather than say that the game could not be loaded.
- Tried: a battle of Mario Kart Super Circuit with four browsers in a room, the start of its race from one cartridge with four, and the desktop application in rooms with browsers, as the host and as a guest.

## D322: folders that cannot be opened are told to administrators (2027-01-01)

A path left behind when a library's folders moved made the Net Yaroze tab go away: the tab is there when there are such games, and only the log said that their folder was not found. The Settings tab of the administration page now names each folder of BIOSes or games the last scan could not open, and whether it is not there or not readable, with a button to look again.

- **Only folders the configuration names**: the default ones (`/library/ps2/games`) are not there for who has no such console.
- **Cartridges' folders too**: a missing one was not even in the log.
- An empty folder is not told: nothing says it should hold something.

## D323: the Colin McRae rallies' stages (2027-01-01)

Colin McRae Rally 3, 04 and 2005 (PlayStation 2) drew their menus well and their stages as huge triangles in every browser. Two faults of ours, neither of the browser nor of the graphics card.

- **A branch that waits reads the new value.** A conditional branch right after the instruction that sets its register reads the old value (see Vice City Stories' spikes). Not when it has to wait for an integer load: what was set just before lands meanwhile. These games load which way to draw a mesh, set the number to compare it with, and branch at once (`ILW vi1`, `IADDIU vi2, vi0, 3`, `IBEQ vi2, vi1`). We compared with the old number, so what crosses the camera's plane was never cut. `branch_stalls` looks for a load two or three instructions before the branch, in the interpreter and the compiler alike; the random programs that compare the two now make such branches.
- **Only these games do it**: of 77 saved scenes of other games, none has such a branch, and their pictures are the same to the pixel.
- **A sprite that draws onto its own texture reads it as it was before**, in software too. Rally 2005 swaps its picture's green and alpha for its shadows with sprites that copy strips of 16 pixels onto themselves, mirrored. The software renderer read pixels just written: the ground was magenta, then dark blue. The graphics card's path had this already (D125). Jak II, Kingdom Hearts II and three Ratchet & Clanks, which soften their picture that way, change slightly: after a second, Jak II's GS memory differs from the card's in 11% of its words instead of 39%, Ratchet & Clank 3's in 10% instead of 40%.
- **Why it was missed.** The saved scenes were used to compare speed, and builds with each other: a picture wrong in the same way before and after passed. Rally 2005's had been noted as odd, and left for later.

## D324: two rules found by looking at every saved scene (2027-01-01)

After D323, the picture of each of the 257 saved PlayStation 2 scenes was looked at, rather than compared with the one before. Two rules of the console were missing.

- **Only a texture with a CLUT loads one.** TEX0's CLD asks for a CLUT load, and means nothing for a format without one (the GS User's Manual gives the CLUT's settings for 8 and 4-bit textures only). Some games set it for 32-bit light maps too: we loaded 16 colours from the light map's pixels over the walls' CLUT, and CBP0 and CBP1 followed. 007: Agent Under Fire and Everything or Nothing had dark specks on walls and ledges, SSX dark patches and SSX Tricky speckles on the snow. With WebGPU and without.
- **V4-5 takes no MODE.** An UNPACK adds the row register as STMOD asks, "except when the input data is in V4-5 format" (the EE User's Manual, 6.3.7). 007: From Russia with Love sends its normals and a flag so, between vectors the row is added to. With the row added, the flag moved each vertex's address by 0x80 quadwords: the program wrote over its own input, read a wrong count from it, and never ended. The game stopped as its first mission began; it plays now.
- **Checked.** A test for each rule. With the first, only scenes of the two Bond games, SSX, SSX Tricky and Tony Hawk's Underground changed; with the second, only From Russia with Love's. Both Bond games and SSX in Chromium with WebGPU: right. From Russia with Love's mission runs at about 40 frames a second there, uncapped.
- **A disc in another's place misleads.** `run-ps2` takes any disc with a state, but the exact arithmetic goes by the disc's serial: three Tony Hawk games looked broken only for that (`EXACT=adds` gives it).

## D325: the GameCube's disc drive's firmware is listed (2027-01-01)

Redump's set of GameCube BIOSes has five images of 128 KiB that are no BIOS: the firmware of the disc drive (Matsushita's), four of the consoles' and one of the developers' consoles', which read another kind of disc. They were passed over without a word.

- **Listed as the PlayStation 2's other firmware is** (D62): in a table of their own under the BIOSes, with version, date and Redump's word. Told by the drive's name inside (`MATSHITA DVD`); the version and date by SHA-1, as the image does not say them plainly.
- **For the website.** `/api/firmware` answers the PlayStation 2's alone, and every console's with `?all=true`, as `/api/bios` does (D300): a desktop app from before would show the drives among the PlayStation 2's. The app has no GameCube page yet.

## D326: assistants read the server over MCP (2027-01-01)

Finding out what goes wrong on a server meant reading its log, which starts again with each deployment and counts games without naming them. The server now answers the Model Context Protocol itself: `overview`, `list_games`, `get_game`, `list_bios`, `list_played`, `list_sessions`, `get_session`, `list_problems`.

- **To read only, and off until turned on.** No tool changes anything or hands out a file. A rescan would have been handy, but one tool that acts would make a leaked token another matter.
- **Access tokens of their own** (`access.rs`), not a user's session: they open `/mcp` and nothing else, have a name and an end (a year at most), and stop with their maker's administrator role. Kept as hashes. They start with `texel_`, so that scanners for leaked secrets can know them.
- **Nobody is named.** Players are numbered within a session, and addresses, e-mail addresses and room codes (which open a room) left out, also inside what browsers sent. A player's words may hold a name nobody can tell for one; they are marked as a player's, since an assistant could take them for instructions.
- **Written by hand** rather than with a library: one route, JSON in and out, no sessions nor streams. The protocol's 2026-07-28 version dropped the handshake that earlier clients start with; both are answered.
- **Limits.** 240 requests a minute for an address, 120 for a token.
- **Which build runs** is told too: the container image sets `TEXEL_COMMIT`.
- **Checked** against a server of its own, with both versions of the protocol and Claude Code's client: refused when off, without a token, with a wrong, expired or revoked one, and from another site; the token refused by the rest of the API.

## D327: PlayStation 2 games seen in play: TOCA Race Driver 2 and 3, Rayman M, Tekken 4, The Sims (2027-01-01)

The 27 games whose saved scenes only showed menus were played and their pictures looked at.

- **Values from the first vertex.** The software GS summed a triangle's values from three weighted vertices: a constant alpha of 0x80 came out 0x7F in places and failed an EQUAL test (holes in Tekken 4's fighters). They now start from the first vertex's value.
- **REGION_REPEAT in mipmaps.** Its mask and offset are halved at each level, as REGION_CLAMP's bounds are in the GS manual (3.4.5), in both renderers. The manual does not say so for REPEAT; TOCA Race Driver 2's billboards do, their offset lying outside the smaller levels.
- **Path 3 and masked lists.** A path 3 transfer under way when a VIF1 list ends with path 3 masked waits for the next list (EE manual 7.1.4). A chain's empty end tag waits for none. TOCA Race Driver 2's and 3's cars.
- **VU0 woken by CTC2.** A VU0 program waiting on a register the EE writes goes on at once, before the EE loads its next data. Rayman M skins its characters so, without waiting.
- **VU1 stopped by a T bit.** To VIF1 it is still running (VU manual, 1.3.3): what the list sends it waits (`Vu::after_t`) until the EE writes CMSAR1 or resets VU1, alike wherever VU1 runs. Its interrupt comes 8 slices (14 µs) after the program starts, not at once: a value found by trying (0 and 2 stop the game, 8 and 64 do not). The Sims needs both: it stopped before its first house.
- **States.** Format 17 adds what waits for a stopped VU1. Older states load without it.
- **Checks.** Each rule has a test. Of 296 saved scenes drawn in software, 95 are the same; the 32 largest differences were looked at, better or equal; the other 169 were not (at most 0.009% of their pixels differ by more than 8 levels). Speed in Chromium is within 2% in five games; software drawing natively is 0–3% slower in most, 5% in THPS4, 9% in TOCA Race Driver 2.
- **Left.** The Sims stops about 25 seconds into its first house, and can lose its menu text; Final Fantasy X-2's films sit too high (DEFERRED).

## D328: covers are asked for when scrolling slows down (2027-01-01)

Scrolling quickly through a long list asked for every cover on the way, hundreds within seconds. Behind a proxy that limits requests (300 a minute, say), the rest was refused, and then the whole site for that address, which looked like a crash.

- **Not while scrolling fast** (`pictures.ts`): covers near the screen are asked for, six at a time, once the page moves slower than 2000 pixels a second. Scrolled slowly, they still come ahead of the screen. The browser's own lazy loading has no such rule, and asks from much further away.
- **Refused is not missing.** After "too many requests", or a proxy's error, nothing is asked for during 5 s (or as long as the answer says), then twice as long each time, up to a minute; a cover is tried again four times. Before, its title took its place until the page was opened again.
- **Checked** in Chromium with 600 made-up games and a limit of 300: scrolling to the end in 6 s asked for 600 covers before, half of them refused, and 53 (table) to 105 (Net Yaroze's grid) now, none refused.

## D329: a page from before an update says so (2027-01-01)

The web app's files are named by their content, so an update replaces them. A page left open since before asked for an emulator that was gone, got `index.html` in its place, and failed with "failed to match magic number".

- **Not found.** The server answers 404 for a file of `/assets/` it does not have; every other unknown path still gets the page.
- **Looked at when something fails** (`updated.ts`): an emulator or a disc's reader that does not start asks whether the page's own main script still exists (its name changes with each version). If not: "Texel was updated. Reload the page to play.", with a button. An old page that works is left alone.
- **Never reloaded by itself**: a game or a room may be under way.
- **Checked** in Chromium on a server of its own, its files replaced under an open page: the notice, then the game after Reload; PlayStation and PlayStation 2 games start as before.

## D330: what the Game Boy Advance still lacked (2027-01-02)

**The console's own BIOS** can be chosen on a game's page and in the desktop app; Texel's own stays the default, as it is free and enough for nearly all games. Two games take their music player from the console's and are silent without it. In a room everyone runs the host's: its code lets the members load the BIOS like the game, if the host has an account.

**Cheat codes**: encrypted CodeBreaker lists are decrypted, codes that wait for the device's button act while they are switched on, and codes may write to registers. Codes that change the encryption (DEADFACE) are refused: nobody published any, and their tables are only in the device.

**Reset in a room** restarts the host's own console; the linked ones go on, as they would on a table.

**Wireless adapters** are linked like the cable, inside one machine that every member runs, so only buttons travel. They are a choice beside the cable, since a console has one or the other plugged in. One cartridge for all stays with the cable: over the adapter it needs the program inside Nintendo's adapter.

**The e-Reader** reads cards from raw or decoded files, or from a picture of the dot code. No cards come with Texel.

**The Game Boy Player's rumble** reaches the gamepad for the games that look for the Player at their start.

**Exact cycles**: reading ahead from the cartridge, copies, interrupts, timers and the serial port follow what public tests measured on consoles, and calls of Texel's BIOS take as long as the console's. 151 of 200 test ROMs pass instead of 81, for about 1% of speed. Two lessons from games: a game's interrupt handler may change r4 to r11, so the BIOS's wait keeps nothing there; and the handler has to find interrupts switched on, since some put back what they find. Two interrupts a cycle apart each come at their own time.

**No compiler**: a frame takes under 1 ms of 16.7 in WebAssembly, and a good part of that is picture and sound.

**The desktop app finds the console's BIOS by its content**: 16 KiB files are common, so only the known one is listed from a BIOS folder.

## D331: PlayStation 2: VU1 waits less and keeps fewer books (2027-01-02)

The Sims read VU1's memory some 190 times a frame, and each read brought over all of VU1's state. Now only the 1 KB block read comes over. Writes still wait for VU1 as before: without that, interrupts came at other times.

The VU compiler kept a history of the flags in memory for every instruction something might read, and chose the right entry as the program ran. It now works out while compiling which instruction's flags each reader sees, and keeps only those. Where a stall makes that unknowable, the history is still used. Each block is compiled twice for this, the first time only to find out.

At the start of a block, the wait for a register is looked for only if the block before may have left it unfinished: one test instead of several loads and branches for each register.

In software drawing, a triangle's weights are worked out once instead of for each of its eleven values, and a row ends where the triangle does.

Left-out "ready at" times that have passed change nothing in a game, but they are in VU0's saved state, which rooms compare: they are still written.

Frames per second, uncapped, WebGPU on, old and new builds in alternation:

| Scene | Chromium | Firefox |
| --- | --- | --- |
| The Sims, house | 34.9 → 47.8 | 27.8 → 41.3 |
| Asterix at the Olympic Games | 55.0 → 61.0 | 49.8 → 56.3 |
| Midnight Club 3 | 66.9 → 69.8 | 60.3 → 63.6 |
| From Russia with Love | 44.1 → 45.1 | 39.1 → 40.7 |
| Downhill Jam | 48.0 → 49.3 | 45.4 → 46.5 |
| Colin McRae Rally 2005 | 62.2 → 63.4 | 47.2 → 48.3 |

Seven others gain up to 2.5% or stay the same. Software drawing is 9% faster in THPS4 and 7% in TOCA Race Driver 2. Checked: 25 scenes end in the same state as before (compiled, interpreted, VU1 on a thread), 112,000 random VU programs give the same compiled and interpreted, and the software-drawn pictures of 23 scenes are identical.

## D332: Super Nintendo and Super Famicom (2027-01-02)

Our own emulator, `crates/snes`, like the other cartridge consoles: interpreted, no BIOS needed, on the website, in rooms with rollback and in the KDE app.

- **Picture and sound.** The picture is drawn by lines, in parts where a game changes it within one; the sound processor keeps step with the main one.
- **The cartridges' chips** are written by us from public descriptions: Super FX, SA-1, S-DD1, CX4, SPC7110, OBC1 and both clocks. DSP-3, DSP-4, ST010, ST011 and ST018 have a program of their own, which is taken from the library, the BIOS folder or the player's files; the game says so when it is missing. DSP-1 and DSP-2 do without it. No such program is bundled.
- **The region** comes from the file's name, then from the header; download re-releases go by the header.
- **Accessories.** Known multitap games offer four seats, in rooms too; the mouse, the Super Scope and the Justifier are played with the computer's mouse, outside rooms.
- **Checked.** Both processors against recordings of real ones; every release of the library run for 40 seconds and continued from a state in a second console: 3,933 of 4,111 without a remark, the others mostly prototypes, homebrew and menus that random buttons do not get past. Cheat codes seen in play (99 lives in Super Mario World).
- **Speed.** 1.5 to 3.4 ms a frame in Chromium and Firefox, of the 16.7 there are, the games with a Super FX or an SA-1 included.

## D333: PlayStation 2: VU1's worker waited for less, colours unpacked in bulk (2027-01-02)

The EE's own writes to VU1's memory no longer make it wait for VU1: its copy of that memory already has them. What a game usually reads back (The Sims, the same two blocks after each program) is asked for together with the work.

The VU compiler leaves compiled code less: a program may end on a branch, square roots of the EFU call the exact unit directly, and XGKICK only notes where the data is. The last 4,096 inverse square roots are remembered.

VIF1 unpacks 16-bit colours (V4-5) in bulk as it did the other formats, and takes a short way for the codes that only set a register. From Russia with Love sends 66,000 such colours a frame, which went word by word.

VU0 programs that wait for the EE in a loop: the EE's compiled code writes VU0's registers itself unless the loop reads that register and its value changes. Flags written meanwhile still reach the flags' history as before, since saved states and rooms compare it.

Frames per second, uncapped, WebGPU on, old and new builds in alternation, the fastest of three rounds or more:

| Scene | Chromium | Firefox |
| --- | --- | --- |
| The Sims, house | 47.1 → 56.8 | 43.3 → 51.0 |
| From Russia with Love | 45.0 → 53.7 | 41.3 → 50.2 |
| Downhill Jam | 48.8 → 51.7 | 46.9 → 48.9 |
| SSX | 51.2 → 51.2 | 47.9 → 48.4 |
| Colin McRae Rally 2005 | 61.8 → 62.6 | 46.0 → 47.9 |
| Ratchet & Clank 3 | 59.9 → 60.7 | 52.6 → 53.9 |
| Ratchet: Deadlocked | 78.4 → 79.5 | 69.1 → 70.7 |
| Asterix at the Olympic Games | 61.3 → 65.8 | 57.1 → 59.8 |
| Midnight Club 3 | 68.6 → 71.4 | 63.2 → 63.7 |
| Liberty City Stories | 58.4 → 58.4 | 67.5 → 70.8 |
| Jak II | 66.3 → 67.2 | 62.9 → 64.5 |
| Pro Skater 4 | 82.7 → 84.8 | 79.3 → 80.4 |
| Kya: Dark Lineage | 75.5 → 76.4 | 66.1 → 66.1 |

In the desktop app: The Sims 64 → 71, From Russia with Love 45 → 51, Ratchet & Clank 3 76 → 77.5; Colin McRae and Jak II the same. Checked: 28 scenes end in the same state as before (compiled, interpreted, VU1 on a thread), and 80,000 random VU programs and 40,000 random EE programs give the same compiled and interpreted.

## D334: Nintendo 64 (2027-01-02)

Our own emulator, `crates/n64`, on the website, in rooms of up to four players and in the KDE app.

- **Low level throughout.** The RSP runs each game's own microcode and the RDP's commands are drawn as the chip draws them, rather than recognising microcodes and drawing their triangles our own way. It is heavier, but one implementation serves every game, and there is no list of games and plugins that suit them.
- **No Nintendo file.** The start-up is our own, in place of the PIF's ROM; the public test programs kept in the repository have Nintendo's part removed.
- **Compiled.** The interpreters came first and stay the reference; the processor's and the RSP's code are compiled to WebAssembly, as the PlayStations', through the same `Backend` (natively by `crates/native-jit`).
- **The same bits whatever draws.** WebGPU draws exactly what the software RDP does, and the processor waits for a page it reads that is still being drawn. So members of a room may draw differently, and a state made with one continues with the other. Upscaling was left out: games read back and redraw their own pictures, and the exact renderer gives no place for more pixels yet.
- **Rooms in step, without rollback**: running several frames again for each late button would not fit in a frame. The buttons are delayed instead, as on the PlayStation 2.
- **An average instruction.** Two cycles each, caches and memory not modelled: games pace themselves by the picture, and modelling caches would cost the compilers most of their gain. Code that measures time sees small differences.
- **Saves.** One file for a game: the cartridge's own memory, then the Controller Paks it used, so that the account, the browser and the app keep one thing. The first controller has a Controller Pak by default, or all of them a Rumble Pak in the games that shake and save in their cartridge; each one's may be changed, also for a Game Boy cartridge. Not one each: South Park Rally asks every player about theirs, and waits for that controller's answer.
- **The Expansion Pak is always in**, as nearly every game runs the same or better with it.
- **Cheat codes wait** for the game to run its picture's interrupt: applied from power on, they change what the cartridge's own start-up checks.
- **64 MB cartridges** are fetched in parts of 8 MB, four at once.
- **A changed cartridge starts.** The start-up code stops at a wrong sum; the Wii's editions and betas have one, so we let it go on.
- **Timings games depend on**, found by playing the whole library: the quarter of a second the memory's set-up takes at power-on (BattleTanx), the beam reading as line 0 until the game sets the picture up (FIFA 64), and then three quarters down the picture, so that the first interrupt comes neither too early (FIFA 64) nor too late (Xena), an RSP seen to have ended interrupting at once (Ogre Battle 64), and the count the start-up's RSP program leaves, by which Rare's later games decide whether to sabotage themselves (Banjo-Tooie, Jet Force Gemini).
- **What saves where is a table by game code** (`games.rs`), completed by watching which games use a memory the table did not give them.
- **The library.** All 1,220 files were played with random buttons, on the card and in software: the same pictures, and practically every shop game plays. Not: Pokémon Stadium (Japan, 1998), which depends on the processor's caches; Pro Mahjong Kiwame 64, past its menu; Mario Tennis in the Wii's editions; some betas, and what needs hardware of its own.
- **Speed.** Frames a second as fast as it goes, with buttons pressed from power on for 20 seconds (the slowest five seconds, and the middle), on a fast desktop computer; a game needs 60, or 50:

| Game | Chromium, WebGPU | Chromium, software | Firefox, WebGPU | Firefox, software |
|---|---|---|---|---|
| Super Mario 64 | 252–357 | 111–185 | 233–261 | 91–116 |
| GoldenEye | 204–242 | 48–111 | 152–170 | 40–98 |
| Conker | 117–173 | 99–119 | 93–115 | 81–109 |
| Banjo-Tooie | 95–310 | 51–185 | 83–290 | 41–93 |
| Donkey Kong 64 | 119–168 | 54–149 | 98–164 | 49–107 |
| Perfect Dark | 188–230 | 35–94 | 65–165 | 29–70 |
| Jet Force | 211–262 | 97–150 | 184–212 | 124–126 |
| Ogre Battle | 201–304 | 108–138 | 150–292 | 86–148 |
| Gauntlet | 144–279 | 84–147 | 143–177 | 76–118 |
| South Park Rally | 320–320 | 34–35 | 229–229 | 29–29 |
| 64 Trump | 134–203 | 16–20 | 84–93 | 11–16 |
| Top Gear Hyper | 192–205 | 15–31 | 137–153 | 14–23 |
| World Driver | 226–230 | 76–80 | 165–171 | 62–66 |
| Turok 2 | 265–313 | 61–96 | 211–242 | 75–76 |
| Star Wars - Rogue | 152–243 | 48–111 | 162–212 | 55–137 |

With WebGPU all have room to spare. Without it, the games in high resolution are too slow, and a few others dip.
