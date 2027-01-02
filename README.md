# Texel

Play PlayStation, PlayStation 2, NES, Super Nintendo, Nintendo 64, Game Boy, Game Boy Color and Game Boy Advance games in the browser or in a desktop app, from a game library you host yourself.

> [!NOTE]
> This project was created with [Claude](https://www.anthropic.com/claude).

Point the server at your games, disc images and cartridge ROMs alike: it identifies and verifies them, finds their artwork and descriptions, and serves a web app where each signed-in user plays them, keeps their own saves, and plays together with friends in rooms. The emulators run in the browser (Rust compiled to WebAssembly); the server serves the files and keeps the saves.

## Consoles

| Console | |
|---|---|
| PlayStation | Played, at full speed |
| PlayStation 2 | Played; most games at full speed on a fast computer |
| NES, Famicom | Played, at full speed |
| Super Nintendo, Super Famicom | Played, at full speed |
| Nintendo 64 | Played, at full speed on a fast computer |
| Game Boy, Game Boy Color | Played, at full speed |
| Game Boy Advance | Played, at full speed |
| PSP, GameCube, SG-1000, Master System, Mega Drive, Saturn, Dreamcast | Listed in the library, not played yet |

The header's brands (Sony, Nintendo, Sega) lead to their consoles. Only the PlayStations take a BIOS image, and the server can download an open-source one for each; the others start without.

- **PlayStation**: movies, CD audio and reverb; upscaling (to 4×, on the GPU through WebGPU), precise geometry without wobbling polygons, widescreen; cheats and patches (draw distance, 60 fps) from DuckStation's database; DualShock with rumble; homebrew and Net Yaroze programs.
- **PlayStation 2**: the heaviest of them. A few games still fall under full speed in browsers (SSX, Colin McRae Rally 2005, Ratchet & Clank 3), and a slower computer shows it in more. Drawn on the GPU through WebGPU, or in software without it. Movies, memory cards, save states and rooms work, SingStar with its microphones too; games that need the hard disk or the EyeToy camera do not.
- **Game Boy and Game Boy Color**: in the first Game Boy's greens, in greys, in the colours a Game Boy Color gives the old ones, or as on a Super Game Boy, with the game's frame. The printer, whose paper is a picture to download, and the camera. Game Genie and GameShark codes.
- **Game Boy Advance**: the cartridges that feel tilting, turning or sunlight, and those with a clock or rumble, also the rumble a few games have on the Game Boy Player. The e-Reader, with pictures or scans of your own cards. GameShark, Action Replay and CodeBreaker codes, pasted as they are published, encrypted or not. Games start with Texel's own start-up program, or with the console's own BIOS where the library has it.
- **NES and Famicom**: at the speed of the console of their region, two players, the light gun aimed with the mouse. Game Genie and Pro Action Replay codes.
- **Super Nintendo and Super Famicom**: at the speed of the console of their region, with the chips their cartridges hold (the Super FX of Star Fox, the SA-1 of Super Mario RPG, and the others). Up to five players where the game knows the multitap, the console's mouse, the Super Scope and the Justifier, played with yours. Game Genie and Pro Action Replay codes. A few games need the program of their chip (DSP-3, DSP-4, ST010, ST011, ST018) among the cartridges: see [Library](#library).
- **Nintendo 64**: its processors run as they are, each game's own graphics and sound programs included, with a start-up of Texel's own: no Nintendo file is needed. Drawn on the GPU through WebGPU, or in software without it, to the same picture. Up to four players; Controller Paks, Rumble Paks, and Transfer Paks with your Game Boy cartridges; the Expansion Pak is always in. GameShark codes. The 64DD, its disk drive, is not there, nor are the microphone (Hey You, Pikachu!) and the mouse.

## Features

- **Library**: CUE/BIN, ISO, CHD, PBP, PlayStation programs (EXE), cartridge ROMs, and zips of these, read without unpacking; discs verified against Redump, cartridges against No-Intro; box art, screenshots and descriptions (libretro-thumbnails, Wikipedia, Wikidata, optionally IGDB).
- **Saves**: memory cards, cartridges' saves and save states per user, in a database, with screenshots. The Saves page manages the cards (renamed, copied, their saves moved between cards) and the cartridges' saves, which can be downloaded and replaced as `.sav` files, from another emulator for example.
- **Rewind**, up to a minute, on the cartridge consoles; their clocks follow the real time.
- **Playing together**: rooms of up to 8 people with a chat, everyone's console running in step. Two play on the console's two controllers (up to four on the Nintendo 64), or on Game Boys joined by the link cable (two, or up to four Game Boy Advances), each with their own cartridge and save, to trade, fight or race; the others watch. On the Game Boy Advance, one cartridge is enough for the games made for it: friends link a console without one, and the game is sent there; and games made for the wireless adapter can use it instead of the cable.
- **On the desktop**: an app for KDE Plasma, with its own library of folders and your server's together (see [The desktop app](#the-desktop-app)).
- **Without an account** (optional, off by default): visitors play games from their own computer, discs and cartridges, their saves kept in their browser, and open rooms where everyone uses their own copy.

BIOS images and games are copyrighted: bring your own, and never commit them. Only signed-in users see the library.

## Library

The server reads directories of BIOS images and of games for each console, read-only, each set by its own variable (see Configuration), by default under `/library`:

```
library/
├── ps1/
│   ├── bios/                       # BIOS images, in any layout, zipped or not
│   └── games/
│       ├── SLES-00049/
│       │   ├── disc.cue            # CUE/BIN, any number of tracks
│       │   ├── track01.bin
│       │   └── track02.bin
│       ├── SCES-01431/
│       │   ├── disc.chd            # MAME CHD (`chdman createcd`)
│       │   ├── disc.sbi            # a LibCrypt-protected disc's SBI file, if Redump's is not wanted
│       │   └── disc.yaml           # where to find the game's details, if the lookup fails
│       ├── Some Game.iso           # a single ISO or BIN
│       ├── A Zipped Game.zip       # an ISO, or a CUE sheet and its BINs, zipped
│       ├── Some Homebrew.exe       # a PlayStation program: homebrew, a Net Yaroze game
│       └── A PSP Conversion.pbp    # PS1 games converted for the PSP (PlayStation Store copies are listed, not played)
├── ps2/
│   ├── bios/                       # PS2 BIOS images (and DVD player, arcade and MechaCon firmware, listed only)
│   └── games/                      # the same formats (PBP and EXE aside)
├── nes/, snes/, n64/, gb/, gbc/, gba/  # cartridges: games/, one ROM a file, zipped or not
│   └── games/
│                                   # listed only, these may be left out:
├── sg1000/, mastersystem/, megadrive/
│   └── games/                      # one ROM a file, zipped or not
├── psp/games/                      # ISO, CHD, zipped or not
└── gamecube/, saturn/, dreamcast/  # bios/ and games/ (the GameCube's: ISO, GCM, RVZ, WIA)
```

- **Several directories**: each variable takes several, separated by `:`, merged as if they were one (to keep games on several volumes, say). A game's saves follow it from one directory to another: they are kept by its path inside its directory.
- **BIOS images** are identified by their content, wherever they are. A PlayStation or PlayStation 2 game needs a BIOS of its region; the server also downloads the open-source BIOSes (OpenBIOS for the PS1, OpenPS2BIOS for the PS2), so games start without a console's BIOS (with less compatibility). [docs/ps1-bios.md](docs/ps1-bios.md) says which PlayStation BIOS to use.
- **Discs** are identified by the serial on them or by their tracks, and grouped by Redump's names (multi-disc games show as one, and the player changes discs). Zipped images are read in place: a deflated one is indexed once, in the background (a few seconds per GB; the index, about 1% of its size, is kept in the state directory). Deflate64 zips are not read.
- **Cartridges** are identified by their checksum in No-Intro's list (the copy libretro publishes), whatever their files are called. A title is listed once, its regions, revisions and re-releases on its page; prototypes and demos have a tab of their own, homebrew and pirated games another. Files No-Intro names `[BIOS]`, and the programs of the Super Nintendo's chips, go to the BIOS page. NES ROMs need their header (`.nes`). Of the Super Nintendo's chips, only the DSP-3 (SD Gundam GX), the DSP-4 (Top Gear 3000), the ST010, the ST011 and the ST018 need their program: a file with the name No-Intro gives it (`DSP4 (World) (Enhancement Chip).bin`), beside the games. The DSP-1 and the DSP-2 use theirs when it is there, and Texel's own version otherwise.
- **Homebrew and Net Yaroze games**: a PlayStation program (a file starting with `PS-X EXE`) is played as a disc made up around it, with any BIOS, OpenBIOS included. The magazines' cover discs with Net Yaroze games are discs like any other. A Net Yaroze game as its author built it, loaded from a PC next to Sony's library, has to be made into one program first ([Yarexe](https://github.com/gwald/Yarexe) does). Texel comes with no games: nearly all of these are still their authors', and those made into one program contain Sony's library. Put them in a directory whose name starts with Net Yaroze (`net-yaroze`, say), in a library's directory or as one: they are listed under the PlayStation's tab, in one of their own next to the official releases. Their author is read from the file's name, `Title (Author).exe`, and their pictures are taken from the games, run for a while in the background.
- **LibCrypt**: some European PS1 discs need their subchannel data, which images do not keep: the server downloads Redump's SBI files and gives each disc its own once it is identified. An SBI file next to an image, named like it, comes first.
- **Game details**: when the lookup finds the wrong game or nothing (a title several games share), a YAML file next to the image, named like it (`disc.chd` → `disc.yaml`), or named after the game's serial anywhere in its console's game directories (`SLES-01893.yaml`), says where to look. Every key is optional:

  ```yaml
  # Redump's "Bomberman (Europe)" is Bomberman Party Edition.
  wikipedia: Bomberman Party Edition    # an English article's title, or an article's URL in any language
  wikidata: Q2909728                    # a Wikidata item, or its URL
  igdb: bomberman-party-edition         # an IGDB slug or URL (when IGDB is configured)
  thumbnails: Bomberman (Europe)        # the name libretro-thumbnails files its images under, if not found
  links:                                # other pages, shown on the game's page
    Eurogamer: https://www.eurogamer.net/...
  ```

  The game's page says when a file has a mistake. Changes take effect on the next scan (the server rescans every 30 minutes, or on an administrator's Rescan).

## Running

Texel needs a MariaDB (or MySQL) database for users, saves and verification hashes; the server creates its tables. It must be reached over HTTPS (or on localhost): the emulators need `SharedArrayBuffer`, which browsers only give to secure pages sent with the server's isolation headers (keep a reverse proxy from removing `Cross-Origin-Opener-Policy` and `Cross-Origin-Embedder-Policy`).

A filter in front of the server that looks for crawlers (CrowdSec, a WAF) takes players for one: a disc is read in blocks, each with its own URL, and the library shows a picture per game. Exempt what is answered with success under `/api/games/<id>/files/<n>/blocks/<n>` and `/api/games/<id>/images/<kind>`. A game whose disc is refused waits, and says so.

### Container

The image is built from the [Dockerfile](Dockerfile) (`docker build -t texel .`), and published as `ghcr.io/sebastka/texel`: `edge` and `sha-<commit>` once CI has passed on master, and a version's tags (`1.2.3`, `1.2`) when it is tagged. With a database (here a temporary one, gone when stopped):

```sh
docker network create texel
docker run -d --rm --name texel-db --network texel \
  -e MARIADB_RANDOM_ROOT_PASSWORD=1 -e MARIADB_DATABASE=texel \
  -e MARIADB_USER=texel -e MARIADB_PASSWORD=change-me \
  mariadb:11.8@sha256:e1d5495f445654134f226f55a41ce0da227116f6f27f283101f405c794d841fc \
  --max-allowed-packet=64M
docker run -d --name texel --network texel -p 127.0.0.1:8080:8080 \
  -e TEXEL_DATABASE_URL=mysql://texel:change-me@texel-db:3306/texel \
  -v /path/to/library:/library:ro -v texel-state:/state \
  ghcr.io/sebastka/texel:edge
docker exec texel /usr/local/bin/texel --create-invite "first user"
```

The last command prints an invitation: open http://localhost:8080, follow "Register with your invitation", and enter its token (see Accounts). The state directory (`/state`) only holds caches (DATs, artwork, game details, zipped images' indexes): it may be emptied, but keeping it saves downloading and indexing again.

### Kubernetes

[`deploy/kubernetes.yaml`](deploy/kubernetes.yaml) is an example: a Deployment (one replica: netplay rooms live in the server's memory), a Service, and a volume for the state directory. It expects the library as a PersistentVolumeClaim, the database URL in a Secret, and an Ingress in front, over HTTPS, passing WebSocket upgrades (netplay). The file's comments list what to provide.

### From source

```sh
nix develop                     # Rust (with the wasm32 target), wasm-bindgen, Node.js, pnpm…
cd frontend
pnpm install
pnpm run wasm                   # the emulators, to WebAssembly
pnpm run build                  # the web app
cd ..
export TEXEL_DATABASE_URL=mysql://texel:change-me@127.0.0.1:13306/texel
export TEXEL_PS1_BIOS=/path/to/ps1/bios TEXEL_PS1_GAMES=/path/to/ps1/games
export TEXEL_PS2_BIOS=/path/to/ps2/bios TEXEL_PS2_GAMES=/path/to/ps2/games
export TEXEL_GBA_GAMES=/path/to/gba/games   # and the other consoles': see Configuration
cargo run --release -p texel-server -- --state ./state --web frontend/dist
```

Without Nix: Rust (as `rust-toolchain.toml` says, with the `wasm32-unknown-unknown` target), `wasm-bindgen-cli` of the version in `crates/web/Cargo.toml`, binaryen's `wasm-opt`, Node.js and pnpm. [ARCHITECTURE.md](ARCHITECTURE.md) describes the code and the tools to work on it.

## Configuration

Environment variables (or the server's options of the same names: `texel --help`):

| Variable | Default | |
|---|---|---|
| `TEXEL_DATABASE_URL` | | Required: `mysql://user:password@host:3306/database` (MariaDB or MySQL; add `?ssl-mode=required` for TLS) |
| `TEXEL_PS1_BIOS` | `/library/ps1/bios` | PlayStation BIOS images (directories, separated by `:`) |
| `TEXEL_PS1_GAMES` | `/library/ps1/games` | PlayStation games (directories, separated by `:`) |
| `TEXEL_PS2_BIOS` | `/library/ps2/bios` | PlayStation 2 BIOS images, and other PS2 firmware to list (directories, separated by `:`) |
| `TEXEL_PS2_GAMES` | `/library/ps2/games` | PlayStation 2 games (directories, separated by `:`) |
| `TEXEL_PSP_GAMES` | `/library/psp/games` | PSP games, listed only |
| `TEXEL_NES_GAMES` | `/library/nes/games` | NES and Famicom cartridges (`.nes`, with their header, zipped or not) |
| `TEXEL_GB_GAMES` | `/library/gb/games` | Game Boy cartridges (`.gb`, zipped or not) |
| `TEXEL_SNES_GAMES` | `/library/snes/games` | Super Nintendo cartridges (`.sfc`, `.smc`, zipped or not), and their chips' programs |
| `TEXEL_N64_GAMES` | `/library/n64/games` | Nintendo 64 cartridges (`.z64`, `.n64`, `.v64`, zipped or not) |
| `TEXEL_GBC_GAMES` | `/library/gbc/games` | Game Boy Color cartridges (`.gbc`, zipped or not) |
| `TEXEL_GBA_GAMES` | `/library/gba/games` | Game Boy Advance cartridges (`.gba`, zipped or not) |
| `TEXEL_GAMECUBE_BIOS`, `TEXEL_GAMECUBE_GAMES` | `/library/gamecube/bios`, `/library/gamecube/games` | GameCube BIOS images (and the disc drive's firmware) and games, listed only |
| `TEXEL_SG1000_GAMES` | `/library/sg1000/games` | SG-1000 cartridges (`.sg`, `.sc`, `.sf`, zipped or not), listed only |
| `TEXEL_MASTERSYSTEM_GAMES` | `/library/mastersystem/games` | Master System cartridges (`.sms`, zipped or not), listed only |
| `TEXEL_MEGADRIVE_GAMES` | `/library/megadrive/games` | Mega Drive cartridges (`.md`, `.gen`, zipped or not), listed only |
| `TEXEL_SATURN_BIOS`, `TEXEL_SATURN_GAMES` | `/library/saturn/bios`, `/library/saturn/games` | Saturn BIOS images and games, listed only |
| `TEXEL_DREAMCAST_BIOS`, `TEXEL_DREAMCAST_GAMES` | `/library/dreamcast/bios`, `/library/dreamcast/games` | Dreamcast BIOS images and games, listed only |
| `TEXEL_STATE` | `/state` | Caches: DATs, artwork, game details, zipped images' indexes (writable; may be emptied) |
| `TEXEL_WEB` | `/usr/share/texel/web` | The built web app |
| `TEXEL_LISTEN` | `0.0.0.0:8080` | Listen address |
| `TEXEL_PUBLIC_URL` | | The address users reach Texel at (`https://texel.example.com`): OpenID Connect's redirect, secure cookies, the same-origin check. Without it, the request's host, over http |
| `TEXEL_TRUSTED_PROXIES` | | Proxies whose `X-Forwarded-For` names the client (an Ingress controller, a reverse proxy): addresses or networks, comma-separated (`10.42.0.0/16`). Set it behind one when visitors are allowed: their limits count by address, and would otherwise all count as the proxy's |
| `TEXEL_VISITOR_ROOMS_AT_ONCE` | `2` | Rooms one visitor's address may have open at once (0: no limit); the whole server allows 20 visitors' rooms |
| `TEXEL_VISITOR_ROOMS_PER_HOUR` | `10` | Rooms one visitor's address may open per hour (0: no limit) |
| `TEXEL_VISITOR_REQUESTS_PER_MINUTE` | `300` | Requests one visitor's address may make per minute to the catalog (names, covers, codes, SBIs) and the open-source BIOSes (0: no limit) |
| `TEXEL_WEBTRANSPORT_LISTEN` | | Netplay's datagrams (WebTransport, HTTP/3): the UDP address to listen at, e.g. `[::]:4433`. Needs the next two; an administrator then turns them on |
| `TEXEL_WEBTRANSPORT_CERT`, `TEXEL_WEBTRANSPORT_KEY` | | A certificate (chain) and its key, PEM, for the name users reach Texel at (as the HTTPS one: e.g. cert-manager's); read again when they change |
| `TEXEL_WEBTRANSPORT_PORT` | the one listened at | The UDP port browsers reach it at, when a load balancer maps another (e.g. 443) |
| `TEXEL_STUN_URLS` | none | Netplay's direct connections (WebRTC): STUN servers, comma-separated (e.g. `stun:turn.example.org:3478`). With these or TURN, rooms offer them |
| `TEXEL_TURN_URLS` | none | TURN relays for members no direct path reaches, comma-separated (e.g. `turn:turn.example.org:3478?transport=udp,turns:turn.example.org:5349`); needs `TEXEL_TURN_SECRET` |
| `TEXEL_TURN_SECRET` | none | The TURN servers' shared secret (coturn's `static-auth-secret`): each member gets a login of its own |
| `TEXEL_TURN_HOURS` | `12` | How long a member's TURN login lasts, from joining |
| `TEXEL_FETCH_METADATA` | `true` | Fetch DATs, artwork, game details, and DuckStation's cheat and patch database |
| `TEXEL_FETCH_OPEN_BIOS` | `true` | Download the open-source BIOSes (OpenBIOS, OpenPS2BIOS) when a newer one is published (checked at start) |
| `TEXEL_VERIFY` | `true` | Hash games in the background to verify them against Redump and No-Intro |
| `TEXEL_PREVIEWS` | `true` | Take pictures of Net Yaroze games in the background, by running each for a while (some 5 seconds of a processor a game, once) |
| `TEXEL_RESCAN_MINUTES` | `30` | Rescan the library periodically (0: off) |
| `TEXEL_IGDB_CLIENT_ID`, `TEXEL_IGDB_CLIENT_SECRET` | | [Twitch application](https://api-docs.igdb.com/#account-creation) credentials, for game details from IGDB |
| `TEXEL_OIDC_ISSUER`, `TEXEL_OIDC_CLIENT_ID` | | OpenID Connect provider and client: sign-in with it is offered when both are set |
| `TEXEL_OIDC_CLIENT_SECRET` | | The client's secret (absent: a public client, PKCE only) |
| `TEXEL_OIDC_SCOPES` | `openid profile email` | Scopes asked for (add the one giving groups, if the provider needs it) |
| `TEXEL_OIDC_GROUPS_CLAIM` | `groups` | The claim listing a user's groups |
| `TEXEL_OIDC_USER_GROUPS` | | Who may sign in: any of these groups (comma-separated); empty: anyone the provider accepts |
| `TEXEL_OIDC_ADMIN_GROUPS`, `TEXEL_OIDC_ADMIN_USERS` | | Administrators: groups; subjects, e-mail addresses or user names (comma-separated) |
| `TEXEL_OIDC_NAME` | `single sign-on` | The provider's name on the sign-in button |
| `TEXEL_SESSION_DAYS` | `30` | Session lifetime |
| `TEXEL_INVITE_DAYS` | `7` | Invitation and reset token lifetime |
| `TEXEL_LOG_FORMAT` | `text` | `text` or `json` |
| `RUST_LOG` | `info` | Log filter |

## Accounts

Everyone signs in; each user has their own memory cards, cartridge saves and save states. Two ways in:

- **OpenID Connect** (single sign-on): set `TEXEL_OIDC_ISSUER`, `TEXEL_OIDC_CLIENT_ID` (and `TEXEL_OIDC_CLIENT_SECRET` for a confidential client) and `TEXEL_PUBLIC_URL`, and register `<TEXEL_PUBLIC_URL>/auth/oidc/callback` as the client's redirect URI (and `<TEXEL_PUBLIC_URL>/` to come back after signing out). Administrators are the users of `TEXEL_OIDC_ADMIN_GROUPS` or `TEXEL_OIDC_ADMIN_USERS`; `TEXEL_OIDC_USER_GROUPS` restricts who may sign in at all.
- **Invitations**, for people without an account at the provider: an administrator creates one (Admin, in the account menu) and hands over its token or its link. They register with it, choosing an e-mail address, a name and a password. Tokens are used once and expire after `TEXEL_INVITE_DAYS`. A forgotten password gets a reset token from the Admin page (its Users tab). Without OpenID Connect (so without administrators), `texel --create-invite "note"` prints an invitation.

A folder of BIOSes or games that the configuration names and the server cannot open is told to administrators in the Settings tab of the administration page, and in the log.

Users who are not administrators are guests: they play, keep saves, open and join rooms; administrators also invite people, manage users and rescan the library.

## Playing

A game's page has its Play button; a PlayStation's or PlayStation 2's, with the memory cards to use (the game's last ones preselected) and the BIOS. The BIOS page starts one of these without a disc, to manage the cards' saves in its own menus.

- **Keyboard**, split like the controller: WASD for the left stick (the D-pad while Analog is off), the arrow keys for the D-pad, I △, J □, K ✕, L ○, Q/E L1/R1, 1/3 L2/R2, C/V L3/R3, Enter Start, Backspace or Right Shift Select; F5 saves a state to slot 1, F9 loads it. On the cartridge consoles, L is A and K is B, WASD and the arrows are both the D-pad, and Q held goes back in time (on the Game Boy Advance, Q and E are its L and R, and Rewind is in the toolbar). On the Nintendo 64, WASD is the stick, the arrow keys the C buttons, TFGH the D-pad, K is A, J B, Space Z, Q and E L and R, and Backspace held goes back in time. A paused game resumes on any key, gamepad button or click, in full screen too.
- **Mouse**: with Mouse on, in the player's toolbar, click the picture and the mouse is the right stick, to look around in games that use it (on PlayStation, with Analog on); the left button is R1, the right one L1, the middle one R3. Escape lets the mouse go. On the Nintendo 64, it is the C buttons, and its left button is Z. Its speed is under the picture, with the controls.
- **Gamepads** use the browser's standard layout, with both sticks; their Home button is the DualShock's Analog button. On the cartridge consoles, the right button is A and the one below B; L1 goes back in time, L2 on the Game Boy Advance. On the Nintendo 64, the left stick is the stick, the right one the C buttons, the button below is A and the left one B, L2 and R2 are Z, and Select goes back in time. A pad the browser does not know shows "Set up gamepad" in the player's toolbar, to record its layout one control at a time.
- **Two players on one screen**: a second gamepad is player 2's as soon as it is connected. Players, in the toolbar, shows who plays with what and changes it, in play too: the keyboard for one and a gamepad for the other, or the two swapped. A gamepad that drops out finds its player again when it is back. Each game starts with the usual: the keyboard, the mouse and the first gamepad for player 1. The Nintendo 64, and the Super Nintendo's games with a multitap, have up to four. No room is needed; in a room, one person plays per computer.
- **The player's toolbar** has save states (4 slots per game, with screenshots), Fast-forward and Fullscreen on every console. On the PlayStations also disc changes, Analog, Resolution (1× to 4×), Precise geometry, Widescreen, Smooth, Download disc (the whole disc kept in the browser, for players far from the server; your account page lists the discs kept, with what they take, to remove one or all); and Codes, for a PlayStation game with cheats or patches: each opt-in, off whenever a game starts or the disc changes (a room plays with its host's).
- **Accessories**, in the toolbar of the cartridge consoles, has what goes around them: other consoles on the link cable (one, or up to three on the Game Boy Advance), for several players on one screen or to trade with yourself, without a cartridge if the game can be sent over the cable ("Single-Pak", on the Game Boy Advance), or on wireless adapters for the games that ask for them; the e-Reader's cards, from a file or a picture; the printer and the camera; the sun; what is in each of the Nintendo 64's controllers (a Controller Pak, a Rumble Pak, or a Game Boy cartridge in a Transfer Pak); the light guns; the Super Nintendo's mouse, captured by a click on the picture until Escape; and cheat codes, pasted or typed, kept in the browser with their game and off whenever it starts.

**Playing together**: Play together, in the header, opens a room; friends join with its code (Join) or its link, signed in or not (then the room's code only lets them load its game). The game the host starts is the room's: everyone's browser runs it in step. Two people play (four on the Nintendo 64), on the console's controllers, handed out by the host (several people on one controller share it); the others watch. With a Game Boy, Game Boy Color or Game Boy Advance game, the second player links a console of their own instead (Accessories), with the same cartridge or another that goes with it: trades and fights then count in both their saves. The host may hide each player's half of the screen from the other. While others are in the room, resets (but the host's own Game Boy Advance: linked consoles go on), save states, rewind, disc changes and typed cheat codes are off. When the host leaves, the first member with an account takes over.

**Games from the computer**, for users and visitors. On a cartridge console's page, "Add games from this computer…" takes ROMs, zipped or not; they are kept in the browser and never sent, and a user's saves of them go to their account. A Super Nintendo game whose chip needs a program (see [Library](#library)) finds it once its file was added the same way. On the PlayStations', "Add a disc from this computer…" takes a CUE sheet with its BIN files (and its SBI file), an ISO, a CHD, a PBP, a zip, or a PlayStation program (EXE). It stays on the computer, read as the game runs; a zip is indexed the first time it is opened. The disc is listed with the library's games, marked "On this computer", and gets the same page: its cover, screenshots, description and details, cheat and patch codes and Redump's LibCrypt data, from the server's catalog by its serial. A user's discs save to their memory cards and save states on the server, under the serial (shared with a library copy of the same game). The BIOS is the open-source one, a file of the player's own (BIOS page, "From this computer"; kept in the browser, never sent), or for users one of the library.

**Without an account**: with Visitors on (Admin, Settings tab; off by default), the sign-in page offers "Play without an account". Visitors get the same Games, BIOS and Saves pages, with only their own discs, cartridges, BIOS files and saves: memory cards are created, imported and exported there, and their saves are listed, copied, moved and deleted; cards and save states stay in the browser. A user's Saves page lists the cards and cartridge saves left in that browser, with "Copy to my account". Visitors open rooms too: everyone chooses their copy of the game, a disc's checked to be the same tracks (a CHD, PBP or zip of the same CUE/BIN will do).

Each room's host chooses three netplay settings in the room bar, all on at first: **rollback**, which hides the input delay, but on the PlayStation 2 (each player runs ahead on the others' last inputs and goes back a few frames when one differs; changed during a game, its session starts again, the others taking the host's state; off by itself while three Game Boy Advances or more are linked), **inputs as datagrams** (WebTransport over UDP, where the server is set up with `TEXEL_WEBTRANSPORT_*`), so that a lost packet no longer holds the game back, and **direct connections** (WebRTC data channels between players, where the server has STUN or TURN servers, `TEXEL_STUN_URLS` and `TEXEL_TURN_*`), so that inputs go straight to the other players, through a TURN relay when no direct path reaches them. Rooms opened by visitors offer direct connections, and visitors get TURN logins, only while an administrator allows it (Admin, Settings tab).

**When a direct connection does not open**, the room says why beside the player's name (the relay refused the login, this network or a VPN blocks it...), and it is tried again for as long as both are in the room; so is the datagram session. With a VPN that leads to the server but not to the relay, Firefox gets no direct connection (it asks the relay from the VPN's address), while Chromium does: let the site go around the VPN, by giving its clients the public address. The account page's **Playing together** section tests each way from one's own browser and network, without a room.

## The desktop app

A native application for KDE Plasma, on Linux: the same emulators and consoles, without a browser (the Game Boy's printer and camera are on the website only). It needs a graphics card with Vulkan.

Signed in to your server, it opens and joins the same rooms as the website: friends play together in the app and in browsers, with direct connections between them where the server offers them. A controller works the menus too: the D-pad or left stick moves, the bottom button chooses, the right one goes back, the shoulder buttons change page; in a game, the Guide button (or Select and Start held for a second) opens the menu.

```sh
nix run github:sebastka/texel#texel-desktop
```

That builds it, emulators included. **To install it already built**, with everything it needs, for x86_64 and aarch64:

```sh
file=texel-desktop-$(uname -m)-linux
url=https://github.com/sebastka/texel/releases/download/edge
curl -fLO "$url/$file.closure.zst" -O "$url/$file.storepath" -O "$url/SHA256SUMS"
sha256sum --check --ignore-missing SHA256SUMS
nix shell nixpkgs#zstd -c zstd -dc "$file.closure.zst" | sudo nix-store --import
nix profile add "$(cat "$file.storepath")"
```

The website's footer links to it from the computers it is made for. The app's About page names its version and commit. `edge` is master's last commit to pass CI, as for the image; a version is under its tag (`v1.2.3`). GitHub attests that this repository's CI made the files: `gh attestation verify <file> --repo sebastka/texel`. A NixOS configuration building the app reuses what was imported only with the same nixpkgs as `flake.lock`.

It works by itself: choose the folders with your games and your BIOS images in Settings. The files can be what the server takes (CUE/BIN, ISO, CHD, PBP, EXE, cartridge ROMs, zips). Memory cards are files, which can be imported and exported.

Games, BIOS images and memory cards are listed as on the website, with descriptions, filters and tabs by console. A game's page can check its files against Redump's or No-Intro's list, which reads them whole once; the Games page's menu can check them all.

It can also sign in to a Texel server (Settings, Texel Server): your browser opens, and asks whether to let the application in. The server's games are then listed with yours, and are read as they are played, the likely next parts ahead of time, as earlier plays showed them; its memory cards and your save states there can be used from both, so a game saved in the application goes on in the browser, and the other way round. A game has the memory cards it was last played with on the website, unless you choose others.

**To play without the server**, on a train say, download the game from its page: the whole disc, with its BIOS and memory cards. It is then listed and played while the server is out of reach, and what you saved is sent when it is back. If the memory card changed on the server meanwhile, both are kept. Settings lists what is downloaded.

- **Keyboard** and gamepads as in the web app. Esc pauses, with the menu: save states, cheats, disc, picture and sound. F5 saves a state and F9 loads it, F11 is full screen, Tab held is fast-forward. The mouse can be the right stick here too (in Controllers, or the pause menu's settings): the game has it while it runs, and Esc gives it back. For two players on one screen, the pause menu's settings say who has the keyboard and which controller.
- **Zipped discs** are read whole once, the first time they are played.
- **The console alone** starts from the BIOS page, to its own menus, where it shows and manages the saves on the memory cards.

## Diagnostics

An administrator may have Texel record how games run (Admin, Settings tab, "Diagnostics"; off by default), to find out what went wrong on someone else's computer or network. Players are told while they play, and get a "Report a problem" button (in the desktop app's pause menu too). The Diagnostics tab lists each room, game and connection test for 14 days, with the players side by side, and gives it as a JSON file. Recorded: speed, waits and members drifting apart; how direct connections were tried, what the STUN and TURN servers answered, the way taken; the browser, its graphics card, errors and warnings; what players report. Never recorded: the chat, passwords, logins; addresses are shortened (`203.0.113.x`).

Every entry is also a line of the server's log, with the target `texel::diagnostics`: `session` (as in the tab), `room`, `member`, `player`, `at` (Unix milliseconds, when it happened; the line's own time is when the server heard of it, up to some seconds later), `kind`, and `data`, JSON in a string. With `TEXEL_LOG_FORMAT=json`, from wherever the logs are (`kubectl logs`, `podman logs`, `journalctl -o cat`):

```sh
# The sessions with problems, and how many.
… | jq -rR 'fromjson? | select(.target == "texel::diagnostics") | .fields | select(.kind | test("^(error|report|desync|room-lost|test-failed)$|-failed$|-lost$")) | [.session, .room, .player, .kind] | @tsv' | sort | uniq -c
# One session, in order.
… | jq -cR 'fromjson? | select(.target == "texel::diagnostics" and .fields.session == "7ab60c8fe6dab6f3") | .fields | {at, player, kind, data: (.data | fromjson)}' | jq -cs 'sort_by(.at)[]'
```

A `RUST_LOG` that names targets must let `texel::diagnostics=info` through.

## Assistants

An AI assistant that speaks MCP (the Model Context Protocol) can look things up in Texel: what the library has and whether its dumps are known ones, folders that could not be opened, which games were played, and the recorded diagnostics. To help with a library, or to find out why a game misbehaves.

It is off by default. An administrator turns it on (Admin, Settings tab, "Assistants") and creates an access token there, with a name and an end, shown once. Then, for Claude Code:

```sh
claude mcp add --transport http texel https://texel.example.com/mcp --header "Authorization: Bearer texel_…"
```

Other assistants: an MCP server over HTTP at `/mcp`, with the token as its bearer token.

- **Read only.** Nothing is changed, and no game, BIOS or save is handed out. The token opens nothing else of Texel.
- **Nobody is named.** Players are numbered within a session; e-mail addresses, network addresses and room codes are left out. A name a player writes in a report is removed when it is that of someone in the session, and cannot be recognised otherwise.
- **Whoever has the token** reads the list of games and the diagnostics until it ends or is revoked: keep it as a password. What players write in reports reaches the assistant, marked as theirs.

## Documentation

- [ARCHITECTURE.md](ARCHITECTURE.md): how the server, the web app and the emulators are built, what each emulator does and lacks, and the tools to work on them.
- [DECISIONS.md](DECISIONS.md): the design decisions, and why.
- [docs/ps1-bios.md](docs/ps1-bios.md): the PlayStation's BIOS versions, which to use, and their checksums.

## Sources of inspiration

Texel's emulators are written from the consoles' documentation and from tests against them, and other emulators were studied for ideas and hardware facts (no code is taken from them):

- [PCSX2](https://github.com/PCSX2/pcsx2): the reference for how the PlayStation 2 behaves, game by game, and how to emulate it.
- [TabStationToo](https://github.com/TabStationToo/TabStationToo): PCSX2 compiled to WebAssembly, for how to make a PlayStation 2 fast in a browser.
- [ps2-web-recomp](https://github.com/snuri00/ps2-web-recomp): PlayStation 2 games recompiled ahead of time to WebAssembly, for what the browser can reach and how its renderer batches work for the GPU.

## License

Texel is under the [MIT License](LICENSE). It downloads but does not include the open-source BIOSes (OpenBIOS and OpenPS2BIOS, MIT as well); BIOS images and games dumped from consoles and discs are not covered: they remain their publishers'.

The web app includes the Share Tech Mono font (Graphite theme), under the [SIL Open Font License 1.1](https://openfontlicense.org).

This software is based in part on the work of the Independent JPEG Group (the small covers in lists, through the [jpeg-encoder](https://crates.io/crates/jpeg-encoder) library).
