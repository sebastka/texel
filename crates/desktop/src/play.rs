//! Starting a game from the library with its BIOS, memory cards, codes and
//! settings, and what is done while it runs.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, bail, ensure};
use serde_json::json;
use sha2::Digest;
use texel_library::codes::GameCodes;
use texel_library::images::Virtual;
use texel_library::scan::Console;
use texel_library::{names, scan, zipimage};
use texel_player::{self as player, Codes, Line, Player, Shape};

use crate::library::why_not;
use crate::reads::Learnt;
use crate::room::{self, CodeSet, Identity, Room, RoomGame};
use crate::server::{self, SLOTS_FROM};
use crate::stream::{Stream, Waits};
use crate::{App, Entry, Event, lock};

/// How to start a game.
#[derive(Clone, Copy, Debug, Default)]
pub struct Options {
    /// From this slot's state.
    pub state: Option<u8>,
}

/// A game being played.
pub struct Playing {
    app: Arc<App>,
    pub entry: Entry,
    pub player: Player,
    /// The memory cards in it, by slot: its own while it runs.
    pub cards: [String; 2],
    /// The BIOS's id: states need it.
    bios: String,
    codes: Mutex<GameCodes>,
    /// The codes on, and their values.
    on: Mutex<BTreeMap<String, u32>>,
    /// A room's guest: the codes are the host's.
    shared: Option<(Codes, bool)>,
}

impl App {
    /// A game's memory cards, by slot (empty: none): those chosen here, else
    /// those it was last played with on the server's website, unless its
    /// saves are on the first one here; else that one.
    pub fn cards_of(&self, e: &Entry) -> [String; 2] {
        if let Some(c) = self.settings().own.get(&e.key).and_then(|o| o.cards.clone()) {
            return c;
        }
        let Some(console) = e.console.console() else {
            return Default::default();
        };
        let first = self.card_names(console).into_iter().next().unwrap_or_default();
        if let Some(there) = self.last_cards(e)
            && !self.has_saves(e, &first)
        {
            return there;
        }
        [first, String::new()]
    }

    /// A disc of the server's.
    fn remote_disc(self: &Arc<Self>, id: &str) -> anyhow::Result<player::Disc> {
        let link = self.need_link()?;
        let (disc, d, sbi, learnt) = self.runtime.block_on(async {
            let reads = format!("games/{id}/reads");
            // (Older servers do not learn; the game does not wait long, nor
            // for a server that did not answer.)
            let learnt = async {
                anyhow::ensure!(self.server_answers(), "the server does not answer");
                tokio::time::timeout(Duration::from_secs(4), link.json::<Learnt>(&reads)).await?
            };
            let (disc, learnt) = tokio::join!(self.open_disc(id), learnt);
            let (disc, d, sbi) = disc?;
            if let Err(e) = &learnt {
                tracing::info!(error = format!("{e:#}"), "what the game reads next is not known");
            }
            anyhow::Ok((disc, d, sbi, learnt.ok()))
        })?;
        let files: Vec<(String, u64)> = d.files.iter().map(|f| (f.name.clone(), f.size)).collect();
        let app = Arc::downgrade(self);
        let waits: Waits = Box::new(move |came| {
            if let Some(app) = app.upgrade() {
                match came {
                    None => app.record("disc-wait", json!({"why": "the server does not answer"})),
                    Some(t) => app.record("disc-back", json!({"seconds": t.as_secs()})),
                }
            }
        });
        let stream = Stream::open(disc, self.runtime.handle().clone(), &self.disc_dir(id), learnt, waits);
        player::disc::open(d.cue.as_deref(), &files, stream, sbi.as_deref())
    }

    fn disc(self: &Arc<Self>, id: &str) -> anyhow::Result<player::Disc> {
        if let Some(id) = server::id_of(id) {
            return self.remote_disc(id);
        }
        let known = self.known();
        let game = known.library.game(id).context("the game is no longer in the library")?;
        let sbi = names::sbi(known.dats.get(game.console), game, || {
            names::identify(known.dats.get(game.console), game, |_| None)
        });
        let sbi = match sbi {
            Some(names::Sbi::Own(f)) => Some(f.read()?),
            Some(names::Sbi::Redump(data)) => Some(data.to_vec()),
            None => None,
        };
        player::disc::from_library(game, sbi.as_deref())
    }

    /// Makes a game's zipped images ready: the whole zip is read, once, to
    /// find any place in it (seconds for a CD, a minute for a DVD). False
    /// when it is ready; else `Event::Prepared` tells.
    pub fn prepare(self: &Arc<Self>, id: &str) -> anyhow::Result<bool> {
        if server::id_of(id).is_some() {
            return Ok(false);
        }
        let known = self.known();
        let game = known.library.game(id).context("the game is no longer in the library")?;
        let wanting: Vec<_> = game
            .files
            .iter()
            .filter_map(|f| match &f.virt {
                Some(Virtual::Zip(e)) if e.index.as_ref().is_some_and(|i| !i.is_file()) => {
                    Some((f.path.clone(), e.clone()))
                }
                _ => None,
            })
            .collect();
        if wanting.is_empty() {
            return Ok(false);
        }
        let (app, id) = (self.clone(), id.to_owned());
        // A thread of its own, which quitting does not wait for (an index
        // half built is not kept). One zip at a time, and the same one once.
        std::thread::Builder::new().name("zips".into()).spawn(move || {
            let turn = lock(&app.zips);
            let read = wanting
                .iter()
                .try_for_each(|(zip, entry)| zipimage::ensure_index(zip, entry).map(|_| ()));
            drop(turn);
            app.tell(Event::Prepared {
                id,
                error: read.err().map(|e| format!("{e:#}")),
            });
        })?;
        Ok(true)
    }

    /// What a player is told of the settings, for a game.
    fn player_settings(&self, e: &Entry, codes: Codes, wide: bool, in_room: bool) -> player::Settings {
        let s = self.settings();
        let own = s.own.get(&e.key).cloned().unwrap_or_default();
        // (It changes what the console computes: not in a room.)
        let widescreen = own.widescreen && !wide && !in_room;
        let shape = own.shape.as_deref();
        player::Settings {
            volume: s.volume,
            smooth: s.smooth,
            shape: match shape {
                Some("fill") => Shape::Fill,
                Some("16:9") => Shape::Ratio(16.0 / 9.0),
                None if widescreen || wide => Shape::Ratio(16.0 / 9.0),
                _ => Shape::Own,
            },
            scale: s.scale,
            precise: s.precise,
            widescreen,
            colours: self.colours(e.console),
            codes,
        }
    }

    /// A state's bytes, here or on the server. Blocking.
    fn read_state(&self, e: &Entry, slot: u8) -> anyhow::Result<Vec<u8>> {
        if slot > SLOTS_FROM {
            let id = e.server.as_deref().context("the game is not on the server")?;
            return self.server_state(id, slot);
        }
        std::fs::read(self.state_path(&e.key, slot, "state")).context("that slot is empty")
    }

    /// Deletes a state, here or on the server. Blocking.
    pub fn delete_state(&self, id: &str, slot: u8) -> anyhow::Result<()> {
        let e = self.entry(id).context("the game is no longer in the library")?;
        if slot > SLOTS_FROM {
            let id = e.server.as_deref().context("the game is not on the server")?;
            return self.delete_server_state(id, slot);
        }
        self.delete_own_state(&e.key, slot)
    }

    /// Whether a disc here is the one of this id on the server: the same
    /// tracks, by their sizes (its serial is).
    fn same_as_server(&self, disc: &str, id: &str) -> anyhow::Result<bool> {
        if server::id_of(disc).is_some() {
            return Ok(true);
        }
        let known = self.known();
        let game = known
            .library
            .game(disc)
            .context("the game is no longer in the library")?;
        let link = self.need_link()?;
        let there: server::RemoteFiles = self.runtime.block_on(link.json(&format!("games/{id}")))?;
        let mut here: Vec<u64> = game.files.iter().map(|f| f.size).collect();
        let mut there: Vec<u64> = there.files.iter().map(|f| f.size).collect();
        here.sort_unstable();
        there.sort_unstable();
        Ok(here == there)
    }

    /// A BIOS's bytes, from here or the server.
    pub(crate) fn read_bios(&self, id: &str) -> anyhow::Result<Vec<u8>> {
        match self.known().library.bios.iter().find(|b| b.id == id) {
            Some(b) => scan::read_bios(b),
            None => self.remote_bios(id),
        }
    }

    /// Starts a game; `events` hears of it (but for its memory cards, saved
    /// here), from the player's threads. The host of a room plays it with
    /// everyone. Blocking: a moment.
    pub fn play(
        self: &Arc<Self>,
        id: &str,
        options: Options,
        events: impl Fn(player::Event) + Send + Sync + 'static,
    ) -> anyhow::Result<Playing> {
        let known = self.known();
        let entry = self.entry(id).context("the game is no longer in the library")?;
        if let Some(why) = &entry.error {
            bail!("{why}");
        }
        let room = self.room().filter(|r| r.is_host());
        let own = self.settings().own.get(&entry.key).cloned().unwrap_or_default();
        let slots = match options.state {
            Some(s) if s > SLOTS_FROM => self.server_states(&entry.id)?,
            Some(_) => self.states(&entry.key),
            None => Vec::new(),
        };
        let slot = slots.into_iter().find(|s| Some(s.slot) == options.state);
        if entry.cartridge {
            let state = slot.as_ref().map(|s| self.read_state(&entry, s.slot)).transpose()?;
            let playing = self.start(
                Start {
                    bios: self.cartridge_bios(entry.console, room.is_some()),
                    disc: None,
                    cartridge: Some(self.insert(&entry)?),
                    names: Default::default(),
                    cards: [None, None],
                    state,
                    shared: None,
                    entry,
                },
                events,
            )?;
            self.played(&playing);
            if room.is_some() {
                self.share_running();
            }
            return Ok(playing);
        }
        let console = entry.console.console().context("no emulator for this console")?;
        // A state needs the BIOS it was saved with.
        let wanted = slot.as_ref().and_then(|s| s.bios.clone()).or(own.bios);
        // For a room, one everybody can have.
        let bios = room
            .as_ref()
            .and_then(|_| known.bios_among(&entry, wanted.as_deref(), |b| known.bios_on_server(&b.id)))
            .or_else(|| known.bios_for(&entry, wanted.as_deref()))
            .with_context(|| {
                format!(
                    "there is no {} BIOS: choose a folder with one in the settings",
                    entry.console.name()
                )
            })?;
        let state = match &slot {
            Some(s) => Some(self.read_state(&entry, s.slot)?),
            None => None,
        };
        // Another copy than the server's: everybody plays the server's.
        let mut disc = entry.id.clone();
        if room.is_some()
            && let Some(there) = known.on_server(&disc)
            && !self.same_as_server(&disc, &there)?
        {
            disc = format!("{}{there}", server::PREFIX);
        }
        self.runtime.block_on(self.ask_last_cards(&entry));
        let names = self.cards_of(&entry);
        self.tell_cards(&entry, &names);
        let image = |name: &String| -> anyhow::Result<Option<Vec<u8>>> {
            if name.is_empty() {
                return Ok(None);
            }
            self.card(console, name).map(Some)
        };
        if names[0] == names[1] && !names[0].is_empty() {
            bail!("the same memory card is in both slots");
        }
        let cards = [image(&names[0])?, image(&names[1])?];
        let playing = self.start(
            Start {
                bios: bios.id.clone(),
                disc: Some(disc),
                cartridge: None,
                names,
                cards,
                state,
                shared: None,
                entry,
            },
            events,
        )?;
        self.played(&playing);
        if room.is_some() {
            self.share_running();
        }
        Ok(playing)
    }

    /// A game started: when is kept.
    fn played(self: &Arc<Self>, playing: &Playing) {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        self.change(|s| s.own.entry(playing.entry.key.clone()).or_default().played = Some(now));
        if let Some(id) = &playing.entry.server {
            self.remote_played(id.clone());
        }
    }

    /// Plays the room's game with the others: the host's state and memory
    /// cards come with it, and nothing of it is kept here. Blocking: a
    /// moment, or as long as a zipped disc takes to be read.
    pub fn play_room(
        self: &Arc<Self>,
        events: impl Fn(player::Event) + Send + Sync + 'static,
    ) -> anyhow::Result<Playing> {
        let room = self.room().context("this is no longer in a room")?;
        let game = room.game().context("the room plays no game now")?;
        if game.bios.is_empty() || game.bios == player::ADVANCE_BIOS {
            return self.play_room_cartridge(&room, &game, events);
        }
        let known = self.known();
        let (mut entry, disc) = match &game.local {
            None => {
                // A copy here spares the server, if it is the same.
                let here = known
                    .library
                    .games
                    .iter()
                    .filter(|g| known.on_server(&g.id).as_ref() == Some(&game.game))
                    .find(|g| self.same_as_server(&g.id, &game.game).unwrap_or(false));
                let disc = here.map_or_else(|| format!("{}{}", server::PREFIX, game.game), |g| g.id.clone());
                let there = known.remote.games.iter().find(|g| g.id == game.game);
                let console = match there {
                    Some(g) => g.console,
                    None => self.runtime.block_on(async {
                        let link = self.need_link()?;
                        let g: server::RemoteConsole = link.json(&format!("games/{}", game.game)).await?;
                        anyhow::Ok(g.console)
                    })?,
                };
                let listed = known.entries().iter().find(|e| e.discs.contains(&disc));
                (listed.cloned().unwrap_or_else(|| Entry::of_room(console, &disc)), disc)
            }
            Some(l) => {
                let same = |g: &&texel_library::scan::Game| {
                    g.console == l.console
                        && g.error.is_none()
                        && g.files.iter().map(|f| f.size).sum::<u64>() == l.size
                        && room::disc_hash(g).is_ok_and(|h| h == l.hash)
                };
                let g = known.library.games.iter().find(same).with_context(|| {
                    format!(
                        "the host plays \"{}\" from their computer, and everyone needs the same copy: \
                         put its disc in one of your games folders",
                        l.title.as_deref().unwrap_or("a disc")
                    )
                })?;
                let listed = known.entries().iter().find(|e| e.discs.contains(&g.id));
                (
                    listed.cloned().unwrap_or_else(|| Entry::of_room(l.console, &g.id)),
                    g.id.clone(),
                )
            }
        };
        if let Some(t) = room.status().title {
            entry.title = t;
        }
        let bios = match game.bios.strip_prefix("local:") {
            None => game.bios.clone(),
            Some(hash) => known
                .library
                .bios
                .iter()
                .find(|b| scan::read_bios(b).is_ok_and(|rom| hex::encode(sha2::Sha256::digest(rom)) == hash))
                .map(|b| b.id.clone())
                .with_context(|| {
                    let name = game.local.as_ref().and_then(|l| l.bios_name.clone());
                    format!(
                        "the host plays with their own BIOS{}, and everyone needs the same: \
                         put it in one of your BIOS folders",
                        name.map(|n| format!(" ({n})")).unwrap_or_default()
                    )
                })?,
        };
        let shared = game.codes.as_ref().map(room::CodeSet::player).unwrap_or_default();
        let playing = self.start(
            Start {
                entry,
                bios,
                disc: Some(disc),
                cartridge: None,
                names: Default::default(),
                // Blank until the host's come.
                cards: [Some(Vec::new()), Some(Vec::new())],
                state: None,
                shared: Some(shared),
            },
            events,
        )?;
        room.attach(playing.player.line());
        Ok(playing)
    }

    /// The same with a cartridge, whose saves are the host's.
    fn play_room_cartridge(
        self: &Arc<Self>,
        room: &Arc<Room>,
        game: &RoomGame,
        events: impl Fn(player::Event) + Send + Sync + 'static,
    ) -> anyhow::Result<Playing> {
        let (mut entry, cartridge) = self.room_cartridge(&game.game, game.local.as_ref())?;
        if let Some(t) = room.status().title {
            entry.title = t;
        }
        let playing = self.start(
            Start {
                entry,
                bios: game.bios.clone(),
                disc: None,
                cartridge: Some(cartridge),
                names: Default::default(),
                cards: [None, None],
                state: None,
                shared: Some(Default::default()),
            },
            events,
        )?;
        room.attach(playing.player.line());
        room.take_links();
        Ok(playing)
    }

    /// Starts a console without a disc, to its own menus. Blocking: a
    /// moment.
    pub fn start_console(
        self: &Arc<Self>,
        bios: &str,
        events: impl Fn(player::Event) + Send + Sync + 'static,
    ) -> anyhow::Result<Playing> {
        ensure!(
            self.room().is_none(),
            "leave the room first: a console without a disc is started alone"
        );
        let known = self.known();
        let bios = known.bios(bios).context("the BIOS is no longer in the library")?;
        let console = bios.console;
        let entry = Entry::console(console);
        let names = self.cards_of(&entry);
        ensure!(
            names[0] != names[1] || names[0].is_empty(),
            "the same memory card is in both slots"
        );
        let image = |name: &String| -> anyhow::Result<Option<Vec<u8>>> {
            (!name.is_empty()).then(|| self.card(console, name)).transpose()
        };
        let cards = [image(&names[0])?, image(&names[1])?];
        self.start(
            Start {
                bios: bios.id.clone(),
                disc: None,
                cartridge: None,
                names,
                cards,
                state: None,
                shared: None,
                entry,
            },
            events,
        )
    }

    fn start(
        self: &Arc<Self>,
        s: Start,
        events: impl Fn(player::Event) + Send + Sync + 'static,
    ) -> anyhow::Result<Playing> {
        let in_room = s.shared.is_some() || self.room().is_some_and(|r| r.is_host());
        let (codes, wide) = s.shared.clone().unwrap_or_default();
        let cartridge = s.cartridge;
        let program = cartridge
            .as_ref()
            .and_then(|c| self.chip_program(&s.entry, &c.rom, s.shared.is_some()));
        // (A room's guest has the host's.)
        let key = cartridge.as_ref().map(|c| c.key.clone()).filter(|k| !k.is_empty());
        let game = player::Game {
            console: s.entry.console,
            bios: if s.bios.is_empty() {
                Vec::new()
            } else {
                self.read_bios(&s.bios)?
            },
            program,
            cartridge,
            disc: s.disc.as_deref().map(|d| self.disc(d)).transpose()?,
            cards: s.cards,
            state: s.state,
            microphones: s.entry.console == Console::Ps2 && s.entry.title.to_lowercase().contains("singstar"),
            settings: self.player_settings(&s.entry, codes, wide, in_room),
        };
        let image = s.disc.as_deref().or(s.entry.cartridge.then_some(s.entry.id.as_str()));
        let of_server = image.is_some_and(|d| server::id_of(d).is_some());
        self.record_game(
            json!({
                "title": s.entry.title,
                "console": s.entry.console,
                "bios": s.bios,
                "disc": match image {
                    None => "none",
                    Some(_) if of_server => "from the server",
                    Some(_) => "from the computer",
                },
            }),
            of_server,
        );
        let cards = s.names.clone();
        let (app, console, names) = (self.clone(), s.entry.console.console(), s.names);
        let player = Player::start(game, move |e| match e {
            // (A room's guest has the host's cards: not kept.)
            player::Event::Card { slot, image } if !names[slot].is_empty() => {
                if let Some(console) = console
                    && let Err(e) = app.save_card(console, &names[slot], &image)
                {
                    app.problem(format!("The memory card {} could not be saved: {e:#}", names[slot]));
                }
            }
            player::Event::Card { .. } => {}
            player::Event::Cartridge { key, save } => {
                if let Err(e) = app.keep_save(&key, &save) {
                    app.problem(format!("What the game saved could not be kept: {e:#}"));
                }
            }
            player::Event::Room(status) => {
                if let Some(r) = app.room() {
                    r.heard(status);
                }
            }
            e => {
                match &e {
                    player::Event::Started { renderer, .. } => app.record_started(renderer),
                    player::Event::Speed { fps, size, .. } => app.record_speed(*fps, *size),
                    player::Event::Failed(why) => app.record_log("error", "game", why),
                    // (One that could not be linked is not in use.)
                    player::Event::Linked {
                        ids, error: Some(_), ..
                    } if app.room().is_none() => {
                        if let Some(r) = &mut *lock(&app.running) {
                            r.others.retain(|o| ids.contains(&o.0));
                        }
                    }
                    _ => {}
                }
                events(e);
            }
        });
        *lock(&self.running) = Some(Running {
            line: player.line(),
            entry: s.entry.clone(),
            disc: s.disc.clone().unwrap_or_default(),
            bios: s.bios.clone(),
            cartridge: key,
            others: Vec::new(),
            last: 0,
            codes: (Codes::default(), false),
            shared: None,
        });
        Ok(Playing {
            app: self.clone(),
            codes: Mutex::new(if s.shared.is_some() {
                GameCodes::default()
            } else {
                self.file_codes(&s.entry.id)
            }),
            cards,
            // (A cartridge's states are not tied to one.)
            bios: if s.entry.cartridge { String::new() } else { s.bios },
            shared: s.shared,
            entry: s.entry,
            player,
            on: Mutex::default(),
        })
    }

    /// The running game as a room plays it: the server's, when it has the
    /// same; else a disc of the members' own.
    fn as_room_game(&self, disc: &str, bios: &str, title: &str) -> anyhow::Result<RoomGame> {
        let known = self.known();
        let there = match known.on_server(disc) {
            Some(id) if self.same_as_server(disc, &id)? => Some(id),
            _ => None,
        };
        let bios_there = known.bios_on_server(bios);
        if let Some(game) = there.filter(|_| bios_there) {
            return Ok(RoomGame {
                game,
                bios: bios.to_owned(),
                codes: None,
                local: None,
                links: Vec::new(),
            });
        }
        let game = known
            .library
            .game(disc)
            .context("the server has not the BIOS this is played with: choose another for this game")?;
        let hash = room::disc_hash(game)?;
        let own = known.library.bios.iter().find(|b| b.id == bios).filter(|_| !bios_there);
        let own_hash = match own {
            Some(b) => Some(hex::encode(sha2::Sha256::digest(scan::read_bios(b)?))),
            None => None,
        };
        let name = own
            .and_then(|b| b.path.file_name())
            .map(|n| n.to_string_lossy().into_owned());
        Ok(RoomGame {
            game: hash.clone(),
            bios: own_hash.map_or_else(|| bios.to_owned(), |h| format!("local:{h}")),
            codes: None,
            local: Some(Identity {
                console: game.console,
                title: Some(title.to_owned()),
                serial: game.serial.clone(),
                size: game.files.iter().map(|f| f.size).sum(),
                hash,
                bios_name: name,
            }),
            links: Vec::new(),
        })
    }

    /// Host: the running game, if any, becomes the room's. The server tells
    /// everyone, this one too (`attach_running`). Blocking.
    pub(crate) fn share_running(&self) {
        let Some(room) = self.room().filter(|r| r.is_host()) else {
            return;
        };
        let cartridge = lock(&self.running)
            .as_ref()
            .and_then(|r| Some((r.entry.clone(), r.cartridge.clone()?, r.bios.clone())));
        if let Some((entry, key, bios)) = cartridge {
            if !bios.is_empty() && !self.known().bios_on_server(&bios) {
                self.problem(
                    "The others cannot play this with you: the server does not have the console's own BIOS. Start the \
                     game again without it."
                        .to_owned(),
                );
                return;
            }
            let game = RoomGame {
                bios,
                ..self.as_room_cartridge(&entry, &key)
            };
            let mut running = lock(&self.running);
            if let Some(r) = running.as_mut().filter(|r| r.cartridge.as_ref() == Some(&key)) {
                // (Consoles linked on this computer go.)
                (r.shared, r.others) = (Some(game.clone()), Vec::new());
                room.load(&game);
            }
            return;
        }
        let running = lock(&self.running)
            .as_ref()
            // (Not a console without a disc.)
            .filter(|r| !r.disc.is_empty())
            .map(|r| (r.disc.clone(), r.bios.clone(), r.entry.title.clone(), r.codes.clone()));
        let Some((disc, bios, title, codes)) = running else {
            return;
        };
        match self.as_room_game(&disc, &bios, &title) {
            Ok(mut game) => {
                if codes.0 != Codes::default() {
                    game.codes = Some(CodeSet::new(&codes.0, codes.1));
                }
                if let Some(r) = lock(&self.running).as_mut().filter(|r| r.disc == disc) {
                    r.shared = Some(game.clone());
                }
                room.load(&game);
            }
            Err(e) => self.problem(format!("The others cannot play this with you: {e:#}")),
        }
    }

    /// A linked console is gone: its cartridge's save is not in use.
    pub(crate) fn unplugged(&self, id: u32) {
        if let Some(r) = &mut *lock(&self.running) {
            r.others.retain(|o| o.0 != id);
        }
    }

    /// Host: the room plays this game: the running one, if it is it.
    pub(crate) fn attach_running(&self, room: &Arc<Room>, game: &RoomGame) {
        let line = lock(&self.running)
            .as_ref()
            .filter(|r| {
                r.shared
                    .as_ref()
                    .is_some_and(|s| s.game == game.game && s.bios == game.bios)
            })
            .map(|r| r.line.clone());
        if let Some(line) = line {
            room.attach(line);
        }
    }
}

/// What a game starts with.
struct Start {
    entry: Entry,
    bios: String,
    /// The disc's id, here or on the server (None: the console alone).
    disc: Option<String>,
    /// A cartridge instead.
    cartridge: Option<player::Cartridge>,
    /// The memory cards to keep, and all their images.
    names: [String; 2],
    cards: [Option<Vec<u8>>; 2],
    state: Option<Vec<u8>>,
    /// A guest's in a room: the host's codes.
    shared: Option<(Codes, bool)>,
}

/// The game that runs, for a room.
pub(crate) struct Running {
    line: Line,
    entry: Entry,
    /// (Empty: none, which no room can play.)
    disc: String,
    bios: String,
    /// What its cartridge's save is kept under.
    pub(crate) cartridge: Option<String>,
    /// The same of the other consoles linked that are this player's, by
    /// their ids.
    pub(crate) others: Vec<(u32, String)>,
    /// The last id given to one, outside rooms.
    pub(crate) last: u32,
    codes: (Codes, bool),
    /// As the room was told of it.
    shared: Option<RoomGame>,
}

impl Running {
    /// Whether a console here has the cartridge whose save is kept so.
    pub(crate) fn plays(&self, key: &str) -> bool {
        let others = self.others.iter().map(|o| &o.1);
        self.cartridge.iter().chain(others).any(|k| k == key)
    }
}

impl Drop for Playing {
    fn drop(&mut self) {
        *lock(&self.app.running) = None;
        self.app.record_game_end();
        // The others stop too, or do not wait for this one.
        if let Some(r) = self.app.room() {
            r.detach();
        }
    }
}

impl Playing {
    /// It is a room's, run in step with the others.
    fn in_room(&self) -> bool {
        self.app.room().is_some_and(|r| r.in_game())
    }

    /// Links one more console, with this cartridge (empty: one without): its
    /// id. In a room: beside the host's, for everyone, instead of this
    /// player's (0: the room gives its id). Blocking: a moment.
    pub fn link(&self, id: &str) -> anyhow::Result<u32> {
        let app = &self.app;
        let entry = || app.entry(id).context("the game is no longer in the library");
        if let Some(room) = app.room().filter(|r| r.in_game()) {
            let game = if id.is_empty() {
                RoomGame::default()
            } else {
                let e = entry()?;
                let key = app.key_of_cartridge(&e)?;
                app.as_room_cartridge(&e, &key)
            };
            room.link_console(Some(&game));
            return Ok(0);
        }
        let console = {
            let mut running = lock(&app.running);
            let r = running.as_mut().context("no game is running")?;
            r.last += 1;
            r.last
        };
        let second = if id.is_empty() {
            app.bare(console)
        } else {
            app.second(&entry()?, console, true)?
        };
        self.player.line().link(second);
        Ok(console)
    }

    /// Takes a linked console away: this player's, or any as the host.
    pub fn unlink(&self, console: u32) {
        if let Some(room) = self.app.room().filter(|r| r.in_game()) {
            return room.unlink_console(console);
        }
        self.player.line().unlink(console);
        self.app.unplugged(console);
    }

    /// Saves a state in a slot, here or on the server; `done` is told, from
    /// another thread.
    pub fn save_state(&self, slot: u8, done: impl FnOnce(Result<(), String>) + Send + 'static) {
        let (app, entry, bios) = (self.app.clone(), self.entry.clone(), self.bios.clone());
        self.player.save_state(move |saved| {
            let saved = match saved {
                Ok(s) => s,
                Err(e) => return done(Err(e)),
            };
            if slot <= SLOTS_FROM {
                return done(
                    app.save_state(&entry.key, slot, &saved, &bios)
                        .map_err(|e| format!("{e:#}")),
                );
            }
            // Not on the player's thread: the game goes on.
            let runtime = app.runtime.handle().clone();
            runtime.spawn(async move {
                let sent = match &entry.server {
                    Some(id) => app.put_server_state(id, slot, saved, &bios).await,
                    None => Err(anyhow::anyhow!("the game is not on the server")),
                };
                done(sent.map_err(|e| format!("{e:#}")));
            });
        });
    }

    /// Blocking: a state of the server's is fetched.
    pub fn load_state(&self, slot: u8, done: impl FnOnce(Result<(), String>) + Send + 'static) {
        match self.app.read_state(&self.entry, slot) {
            Ok(state) => self.player.load_state(state, done),
            Err(e) => done(Err(format!("{e:#}"))),
        }
    }

    /// Puts another of the game's discs in the drive.
    pub fn change_disc(&self, id: &str, done: impl FnOnce(Result<(), String>) + Send + 'static) {
        if self.in_room() {
            return done(Err("not while playing in a room".into()));
        }
        match self.app.disc(id) {
            Ok(d) => {
                if let Some(r) = &mut *lock(&self.app.running) {
                    id.clone_into(&mut r.disc);
                }
                self.player.change_disc(d, done);
            }
            Err(e) => done(Err(format!("{e:#}"))),
        }
    }

    /// Turns a code on with a value (its choice), or off.
    pub fn code(&self, id: &str, value: Option<u32>) {
        // (A room's are those its game started with.)
        if self.in_room() {
            return;
        }
        match value {
            Some(v) => lock(&self.on).insert(id.to_owned(), v),
            None => lock(&self.on).remove(id),
        };
        self.refresh();
    }

    /// The codes on, and their values.
    pub fn codes_on(&self) -> BTreeMap<String, u32> {
        lock(&self.on).clone()
    }

    /// Tells the player the settings as they are now.
    pub fn refresh(&self) {
        // (Typed while it runs.)
        if self.entry.cartridge {
            *lock(&self.codes) = self.app.file_codes(&self.entry.id);
        }
        let (codes, wide) = self
            .shared
            .clone()
            .unwrap_or_else(|| code_set(&lock(&self.codes), &lock(&self.on)));
        if let Some(r) = &mut *lock(&self.app.running) {
            r.codes = (codes.clone(), wide);
        }
        let settings = self
            .app
            .player_settings(&self.entry, codes, wide, self.app.room().is_some());
        self.player.set(settings);
    }
}

/// What the player runs for the codes on, and whether they draw for 16:9
/// themselves.
fn code_set(codes: &GameCodes, on: &BTreeMap<String, u32>) -> (Codes, bool) {
    let mut out = Codes::default();
    let mut wide = false;
    for (prefix, list) in [("p:", &codes.patches), ("c:", &codes.cheats)] {
        for c in list {
            let id = format!("{prefix}{}", c.name);
            let Some(&value) = on.get(&id) else { continue };
            if why_not(c).is_some() {
                continue;
            }
            out.codes.push((id, c.filled(value), c.activation()));
            // Settings are the patches' only.
            if prefix == "p:" {
                out.overclock = out.overclock.max(c.overrides.cpu_overclock);
                out.ram_mib = out.ram_mib.max(c.overrides.ram_mib);
                wide |= c.overrides.aspect_ratio.as_deref() == Some("16:9");
            }
        }
    }
    (out, wide)
}

#[cfg(test)]
mod tests {
    use super::*;
    use texel_ps1::cheats::file::FileCode;

    #[test]
    fn codes_bring_their_settings() {
        let code = |name: &str, body: &str| FileCode {
            name: name.into(),
            kind: "Gameshark".into(),
            body: body.into(),
            ..FileCode::default()
        };
        let mut fast = code("Fast", "80001234 00??");
        fast.overrides.cpu_overclock = Some(300);
        fast.overrides.aspect_ratio = Some("16:9".into());
        let mut other = code("Assembled", "x");
        other.kind = "Assembly".into();
        let codes = GameCodes {
            available: true,
            patches: vec![fast, other],
            cheats: vec![code("Lives", "80001234 0063")],
        };
        let on = BTreeMap::from([("p:Fast".to_owned(), 0x1f), ("p:Assembled".to_owned(), 0)]);
        let (set, wide) = code_set(&codes, &on);
        assert!(wide);
        assert_eq!(set.overclock, Some(300));
        assert_eq!(set.codes.len(), 1);
        assert_eq!(set.codes[0].1.trim(), "80001234 001F");
        assert_eq!(code_set(&codes, &BTreeMap::new()).0, Codes::default());
    }
}
