//! Starting a game from the library with its BIOS, memory cards, codes and
//! settings, and what is done while it runs.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, bail};
use texel_library::codes::GameCodes;
use texel_library::images::Virtual;
use texel_library::{names, scan, zipimage};
use texel_player::{self as player, Codes, Player};

use crate::library::why_not;
use crate::server::{self, SLOTS_FROM};
use crate::stream::Stream;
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
    /// The BIOS's id: states need it.
    bios: String,
    codes: GameCodes,
    /// The codes on, and their values.
    on: Mutex<BTreeMap<String, u32>>,
}

impl App {
    /// A game's memory cards, by slot (empty: none).
    pub fn cards_of(&self, e: &Entry) -> [String; 2] {
        if let Some(c) = self.settings().own.get(&e.key).and_then(|o| o.cards.clone()) {
            return c;
        }
        let first = self.card_names(e.console).into_iter().next().unwrap_or_default();
        [first, String::new()]
    }

    /// A disc of the server's.
    fn remote_disc(&self, id: &str) -> anyhow::Result<player::Disc> {
        let link = self.need_link()?;
        let (d, sbi) = self.runtime.block_on(async {
            let d: server::RemoteFiles = link.json(&format!("games/{id}")).await?;
            let sbi = if d.sbi {
                Some(link.bytes(&format!("games/{id}/sbi")).await?)
            } else {
                None
            };
            anyhow::Ok((d, sbi))
        })?;
        let files: Vec<(String, u64)> = d.files.iter().map(|f| (f.name.clone(), f.size)).collect();
        let discs = self.places.cache.join("server/discs");
        let stream = Stream::open(link, self.runtime.handle().clone(), &discs, id, &d.files)?;
        player::disc::open(d.cue.as_deref(), &files, stream, sbi.as_deref())
    }

    fn disc(&self, id: &str) -> anyhow::Result<player::Disc> {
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
    fn player_settings(&self, e: &Entry, codes: Codes, wide: bool) -> player::Settings {
        let s = self.settings();
        let own = s.own.get(&e.key).cloned().unwrap_or_default();
        let widescreen = own.widescreen && !wide;
        let shape = own.shape.as_deref();
        player::Settings {
            volume: s.volume,
            smooth: s.smooth,
            ratio: match shape {
                Some("fill") => None,
                Some("16:9") => Some(16.0 / 9.0),
                None if own.widescreen || wide => Some(16.0 / 9.0),
                _ => Some(4.0 / 3.0),
            },
            scale: s.scale,
            precise: s.precise,
            widescreen,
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
        let e = self.game(id).context("the game is no longer in the library")?;
        if slot > SLOTS_FROM {
            let id = e.server.as_deref().context("the game is not on the server")?;
            return self.delete_server_state(id, slot);
        }
        self.delete_own_state(&e.key, slot)
    }

    /// Starts a game; `events` hears of it (but for its memory cards, saved
    /// here), from the player's threads. Blocking: a moment.
    pub fn play(
        self: &Arc<Self>,
        id: &str,
        options: Options,
        events: impl Fn(player::Event) + Send + Sync + 'static,
    ) -> anyhow::Result<Playing> {
        let known = self.known();
        let entry = known
            .find(id)
            .cloned()
            .context("the game is no longer in the library")?;
        if let Some(why) = &entry.error {
            bail!("{why}");
        }
        let own = self.settings().own.get(&entry.key).cloned().unwrap_or_default();
        let slots = match options.state {
            Some(s) if s > SLOTS_FROM => self.server_states(&entry.id)?,
            Some(_) => self.states(&entry.key),
            None => Vec::new(),
        };
        let slot = slots.into_iter().find(|s| Some(s.slot) == options.state);
        // A state needs the BIOS it was saved with.
        let wanted = slot.as_ref().and_then(|s| s.bios.clone()).or(own.bios);
        let bios = known.bios_for(&entry, wanted.as_deref()).with_context(|| {
            format!(
                "there is no {} BIOS: choose a folder with one in the settings",
                entry.console.name()
            )
        })?;
        let state = match &slot {
            Some(s) => Some(self.read_state(&entry, s.slot)?),
            None => None,
        };
        let cards = self.cards_of(&entry);
        let image = |name: &String| -> anyhow::Result<Option<Vec<u8>>> {
            if name.is_empty() {
                return Ok(None);
            }
            self.card(entry.console, name).map(Some)
        };
        if cards[0] == cards[1] && !cards[0].is_empty() {
            bail!("the same memory card is in both slots");
        }
        let game = player::Game {
            console: entry.console,
            bios: match known.library.bios.iter().find(|b| b.id == bios.id) {
                Some(b) => scan::read_bios(b)?,
                None => self.remote_bios(&bios.id)?,
            },
            disc: Some(self.disc(&entry.id)?),
            cards: [image(&cards[0])?, image(&cards[1])?],
            state,
            settings: self.player_settings(&entry, Codes::default(), false),
        };
        let (app, console) = (self.clone(), entry.console);
        let player = Player::start(game, move |e| match e {
            player::Event::Card { slot, image } => {
                if let Err(e) = app.save_card(console, &cards[slot], &image) {
                    app.problem(format!("The memory card {} could not be saved: {e:#}", cards[slot]));
                }
            }
            e => events(e),
        });
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        self.change(|s| s.own.entry(entry.key.clone()).or_default().played = Some(now));
        if let Some(id) = &entry.server {
            self.remote_played(id.clone());
        }
        Ok(Playing {
            app: self.clone(),
            codes: self.file_codes(&entry.id),
            bios: bios.id.clone(),
            entry,
            player,
            on: Mutex::default(),
        })
    }
}

impl Playing {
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
        match self.app.disc(id) {
            Ok(d) => self.player.change_disc(d, done),
            Err(e) => done(Err(format!("{e:#}"))),
        }
    }

    /// Turns a code on with a value (its choice), or off.
    pub fn code(&self, id: &str, value: Option<u32>) {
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
        let (codes, wide) = code_set(&self.codes, &lock(&self.on));
        self.player.set(self.app.player_settings(&self.entry, codes, wide));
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
