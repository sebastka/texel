//! The console's thread: runs the machine a frame at a time, on time, and
//! does what the application asks between frames.

use std::io::{Read, Write};
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use texel_cartridge::{self as cartridge, Shown};
use texel_disc::FileReader;
use texel_library::platform::Platform;
use texel_ps1::{Rewind, System};
use texel_ps2::Ps2;
use texel_ps2::gs::Rendering;

use crate::aim::beam_dots;
use crate::mouse::Mouse;
use crate::n64;
use crate::netplay::{self, Half, PORTS, Session, Step};
use crate::pads::{self, Pad};
use crate::sound::Sound;
use crate::video::{Draw, GsState, Handle, Look};
use crate::{Aim, Codes, Disc, Do, Event, Game, Kind, Pointer, Saved, Second, Settings, Shape, lock};

/// Memory cards (and cartridges) are saved so often, when written.
const CARDS_EVERY: Duration = Duration::from_secs(1);
/// Going fast, pictures shown so often.
const FAST_SHOWS_EVERY: Duration = Duration::from_millis(15);
/// Going fast, a cartridge's console runs so many times its speed, where a
/// computer could do fifty: nobody could stop in time.
const FAST_CARTRIDGE: f64 = 8.0;
/// Going back, the pause between two steps, of a tenth of a second each.
const BACK_EVERY: Duration = Duration::from_millis(33);

enum Machine {
    Ps1(Box<System>),
    Ps2(Box<Ps2>),
    Cartridge(Box<Cartridge>),
}

/// A console of cartridges.
struct Cartridge {
    machine: cartridge::Machine,
    kind: Kind,
    senses: cartridge::Senses,
    /// What the save is kept under (`Cartridge::key`).
    key: String,
    /// The others to be linked: in a room, its members', whose cartridges
    /// are here. The machine has some of them already.
    others: Vec<Beside>,
    /// The ids of those linked, as last told.
    told: Vec<u32>,
    told_wireless: bool,
    /// The light gun is plugged in.
    gun: bool,
    /// What is, in a controller's place, when alone.
    pointer: Option<Pointer>,
}

/// Another console.
struct Beside {
    id: u32,
    /// In a room: who brought it, and whether it is this player's.
    by: u8,
    mine: bool,
    /// What its saves are kept under here; empty: not kept.
    key: String,
    /// What its cartridge had saved.
    save: Vec<u8>,
    /// The epoch of the room in which the host was sent that.
    brought: Option<u32>,
    /// It could not be linked.
    failed: bool,
}

/// What a player's hands do besides a controller, as the application hears
/// of it.
pub struct Hands {
    pub keys: Arc<Mutex<Pad>>,
    pub mouse: Arc<Mutex<Mouse>>,
    pub aim: Arc<Mutex<Option<Aim>>>,
}

impl Cartridge {
    fn new(kind: Kind, game: &mut Game) -> Result<Self, String> {
        let given = game.cartridge.take().ok_or("no cartridge")?;
        let start = cartridge::Start {
            look: game.settings.colours,
            name: given.name,
            zone: crate::clock::zone(),
            small: false,
            // (Its chip's program, or its console's own BIOS.)
            boot: game
                .program
                .take()
                .or_else(|| Some(std::mem::take(&mut game.bios)).filter(|b| !b.is_empty())),
        };
        let mut machine = kind.open(&given.rom, &start, now())?;
        n64::speed_up(&mut machine)?;
        if let Some(save) = given.save {
            machine
                .load_save(0, &save)
                .map_err(|e| format!("what was saved in the cartridge cannot be read: {e}"))?;
        }
        Ok(Self {
            senses: machine.core().senses(),
            machine,
            kind,
            key: given.key,
            others: Vec::new(),
            told: Vec::new(),
            told_wireless: false,
            gun: false,
            pointer: None,
        })
    }

    /// Consoles are linked to it (Game Boy cartridges in Transfer Paks are
    /// none).
    fn has_others(&self) -> bool {
        self.machine.is_linked() && self.senses.pak.is_none()
    }

    /// Its controllers have sticks; or the left one tilts it, or turns it.
    fn has_stick(&self, port: usize) -> bool {
        if self.senses.sticks {
            return true;
        }
        (self.senses.tilt || self.senses.gyro) && (port == 0 || self.machine.is_linked())
    }

    /// What the games wrote to their cartridges, once they are done writing,
    /// or `now`.
    fn saves(&mut self, events: &(dyn Fn(Event) + Send + Sync), now: bool) {
        let linked = self.machine.linked();
        let others = linked.iter().map(|id| self.others.iter().find(|o| o.id == *id));
        let keys = others.map(|o| o.map_or("", |o| &o.key));
        for (k, key) in std::iter::once(&*self.key).chain(keys).enumerate() {
            if !key.is_empty()
                && let Some(save) = self.machine.take_save(k, now)
            {
                events(Event::Cartridge { key: key.into(), save });
            }
        }
    }

    /// Tells which consoles are linked, when that changed.
    fn tell(&mut self, events: &(dyn Fn(Event) + Send + Sync), error: Option<String>) {
        let ids = self.machine.linked();
        let wireless = self.machine.is_wireless();
        if ids != self.told || wireless != self.told_wireless || error.is_some() {
            self.told.clone_from(&ids);
            self.told_wireless = wireless;
            let cards = self.machine.core().takes_cards();
            events(Event::Linked {
                ids,
                wireless,
                cards,
                error,
            });
        }
    }

    /// One more at hand: in a room, linked once its save is here too
    /// (`Seat::links`); else at once.
    fn link(&mut self, s: Second, in_room: bool, events: &(dyn Fn(Event) + Send + Sync)) {
        let save = s.cartridge.save.unwrap_or_default();
        self.machine.prepare(s.id, s.cartridge.rom, s.colours);
        let plugged = if in_room {
            Ok(())
        } else {
            self.machine.plug(s.id, &save)
        };
        if plugged.is_ok() {
            self.others.push(Beside {
                id: s.id,
                by: s.by,
                mine: s.mine,
                key: s.cartridge.key,
                save,
                brought: None,
                failed: false,
            });
        } else {
            self.machine.forget(s.id);
        }
        self.tell(events, plugged.err());
    }

    /// Without that one, its save kept. (In a room, the host takes it from
    /// the machine, and the others get its state.)
    fn unlink(&mut self, id: u32, in_room: bool, events: &(dyn Fn(Event) + Send + Sync)) {
        self.saves(events, true);
        self.others.retain(|o| o.id != id);
        self.machine.forget(id);
        if !in_room {
            self.machine.unplug(id);
        }
        self.tell(events, None);
    }

    /// Alone.
    fn unlink_all(&mut self, events: &(dyn Fn(Event) + Send + Sync)) {
        let ids: Vec<u32> = self.others.iter().map(|o| o.id).chain(self.machine.linked()).collect();
        for id in ids {
            self.unlink(id, false, events);
        }
    }

    /// The light gun where it is aimed, on the picture shaped `shape`.
    fn aim(&mut self, aim: Option<Aim>, shape: Shape) {
        let takes = self.senses.zapper || matches!(self.pointer, Some(Pointer::SuperScope | Pointer::Justifier));
        if !takes || (aim.is_none() && !self.gun) {
            return;
        }
        self.gun = aim.is_some();
        let (size, ratio) = (self.machine.size(), crate::video::ratio(shape, self.ratio()));
        let gun = aim.map(|a| a.on(size, ratio));
        self.machine.core_mut().set_gun(gun);
    }

    /// Its own mouse, as the player's moved.
    fn mouse(&mut self, mouse: &Mutex<Mouse>, shape: Shape) {
        if self.pointer != Some(Pointer::Mouse) {
            return;
        }
        let (size, ratio) = (self.machine.size(), crate::video::ratio(shape, self.ratio()));
        let ([right, down], buttons) = lock(mouse).take_way(beam_dots(size), ratio);
        self.machine.core_mut().move_mouse(right, down, buttons);
    }

    /// The buttons that go back in time: those its controller does not have.
    /// (Not with others linked.)
    fn back(&self) -> u16 {
        const L1_L2: u16 = 1 << 10 | 1 << 8;
        const L2: u16 = 1 << 8;
        match self.kind {
            _ if self.has_others() => 0,
            Kind::Small(cartridge::Kind::Gb) => L1_L2,
            // (L2 is its Z.)
            Kind::N64 => 1,
            _ => L2,
        }
    }

    fn ratio(&self) -> f32 {
        let (w, h) = self.machine.size();
        w as f32 * self.machine.core().pixel() as f32 / h as f32
    }

    fn show(&self, video: &Handle) {
        let (w, h) = self.machine.size();
        let pixel = self.machine.core().pixel() as f32;
        video.frame(Draw::Pixels(w as u32, h as u32, pixel, self.machine.frame()));
    }

    /// The codes refused, and why.
    fn set_codes(&mut self, codes: &Codes) -> Vec<(String, String)> {
        let blocks: Vec<String> = codes
            .codes
            .iter()
            .map(|(name, code, _)| {
                // (An empty line would end it.)
                let lines: Vec<&str> = code.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
                format!("{}\n{}", name.replace('\n', " "), lines.join("\n"))
            })
            .collect();
        self.machine.set_codes(&blocks.join("\n\n"))
    }
}

/// The world's time (Unix, ms).
fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64() * 1000.0)
}

fn medium(disc: Disc) -> texel_disc::Disc<Box<dyn FileReader>> {
    disc.map_reader(|r| r as Box<dyn FileReader>)
}

/// The GS forwards what it is sent to the drawing thread, which has its
/// memory.
fn draw_elsewhere(ps2: &mut Ps2, video: &Handle) {
    let bus = &mut ps2.bus;
    bus.gs.rendering = Rendering::Stream;
    bus.gs.clear_commands();
    bus.gif.set_forward(true);
    let video = video.clone();
    bus.fetch_vram = Some(Box::new(move |gif, gs, first, to| {
        let mut stream = Vec::new();
        gif.forward_to(&mut stream);
        video.send(Draw::Ps2(gs.privileged.clone(), stream, false));
        if to.is_empty() {
            return true;
        }
        let memory = video.ask(|reply| Draw::Memory(first, to.len() as u32, reply));
        match memory {
            Some(m) if m.len() == to.len() => {
                to.copy_from_slice(&m);
                true
            }
            _ => false,
        }
    }));
}

/// The drawing thread's GS goes on from this one.
fn restore_there(ps2: &Ps2, video: &Handle) {
    video.send(Draw::Restore(Box::new(GsState {
        state: Ps2::gs_state(&ps2.bus.gif, &ps2.bus.gs),
        memory: ps2.bus.gs.mem.words.to_vec(),
        clut: ps2.bus.gs.clut().to_vec(),
    })));
}

/// The PlayStation's native picture is drawn by the drawing thread too, and
/// asked for when the console reads it.
fn defer(system: &mut System, video: &Handle) {
    let v = video.clone();
    system.set_gpu_deferred(Some(Box::new(move |commands, vram| {
        v.send(Draw::Ps1(commands, None));
        if let Some(there) = v.ask(Draw::Vram)
            && there.len() == vram.len()
        {
            vram.copy_from_slice(&there);
        }
    })));
}

/// Compiled code from now on, VU1 on a thread of its own, which gives what it
/// draws to the drawing thread itself.
fn compile_ps2(ps2: &mut Ps2, video: &Handle) -> Result<(), String> {
    texel_native_jit::attach_ps2(ps2)?;
    texel_native_jit::thread_vu1(ps2, Some(video.vu1.clone()));
    Ok(())
}

impl Machine {
    fn new(game: &mut Game, video: &Handle) -> Result<Self, String> {
        if let Some(kind) = crate::cartridges(game.console) {
            return Ok(Self::Cartridge(Box::new(Cartridge::new(kind, game)?)));
        }
        let cards = std::mem::take(&mut game.cards);
        let disc = game.disc.take().map(medium);
        match game.console {
            Platform::Ps1 => {
                let mut system = Box::new(System::new(&game.bios).map_err(|e| e.to_string())?);
                texel_native_jit::attach_ps1(&mut system)?;
                system.set_gpu_recording(true);
                defer(&mut system, video);
                for (slot, card) in cards.into_iter().enumerate() {
                    let card = card.map(|c| Some(c).filter(|c| !c.is_empty()));
                    system.set_memory_card(slot, card).map_err(|e| e.to_string())?;
                }
                if let Some(d) = disc {
                    system.insert_disc(Some(d));
                }
                Ok(Self::Ps1(system))
            }
            Platform::Ps2 => {
                if texel_ps2::bios::identify(&game.bios).is_none() {
                    return Err("not a PlayStation 2 BIOS".into());
                }
                let mut ps2 = Box::new(Ps2::new(&game.bios));
                draw_elsewhere(&mut ps2, video);
                compile_ps2(&mut ps2, video)?;
                if game.microphones {
                    ps2.plug_microphones(true);
                }
                for (slot, card) in cards.into_iter().enumerate() {
                    ps2.bus.iop.sio2.cards[slot] = card.map(|c| {
                        let image = Some(&c[..]).filter(|c| !c.is_empty());
                        Box::new(texel_ps2::memcard::MemoryCard::new(image))
                    });
                }
                if let Some(d) = disc {
                    ps2.insert_disc(d, true)?;
                }
                Ok(Self::Ps2(ps2))
            }
            other => Err(format!("no emulator for the {} yet", other.name())),
        }
    }

    fn rate(&self) -> u32 {
        match self {
            Self::Ps1(_) | Self::Cartridge(_) => 44_100,
            Self::Ps2(_) => 48_000,
        }
    }

    fn pal(&self) -> bool {
        match self {
            Self::Ps1(s) => s.is_pal(),
            Self::Ps2(p) => p.bus.pal(),
            Self::Cartridge(c) => c.machine.core().rate() < 55.0,
        }
    }

    /// Frames a second.
    fn pace(&self) -> f64 {
        match self {
            Self::Cartridge(c) => c.machine.core().rate(),
            _ if self.pal() => 49.76,
            _ => 59.83,
        }
    }

    /// The buttons that go back in time, if any.
    fn back(&self) -> u16 {
        match self {
            Self::Cartridge(c) => c.back(),
            _ => 0,
        }
    }

    fn hold(&mut self, port: usize, pad: Pad) {
        match self {
            // (They have two controllers.)
            Self::Ps1(_) | Self::Ps2(_) if port > 1 => {}
            Self::Ps1(s) => {
                s.set_buttons(port, pad.buttons);
                s.set_axes(port, pad.axes);
            }
            Self::Ps2(p) => p.set_pad(port, pad.buttons, pad.axes),
            Self::Cartridge(c) => {
                if port == 0 || c.machine.is_linked() {
                    // (Whether it feels it or not, and computed as the
                    // website does: a room's members agree.)
                    let [left, up, ..] = pad.axes.map(|a| -(f32::from(a) - 128.0) / 128.0);
                    c.machine.core_mut().set_tilt(port, left, up);
                }
                c.machine.core_mut().set_sticks(port, pad.axes);
                c.machine.press(port, pad.buttons);
            }
        }
    }

    fn rumble(&self, port: usize) -> (u8, u8) {
        match self {
            Self::Ps1(_) | Self::Ps2(_) if port > 1 => (0, 0),
            Self::Ps1(s) => s.rumble(port),
            Self::Ps2(p) => p.bus.iop.sio2.pads.get(port).map_or((0, 0), |p| p.rumble),
            Self::Cartridge(c) => (0, if c.machine.core().rumble(port) { 0xC0 } else { 0 }),
        }
    }

    fn analog(&self, port: usize) -> bool {
        match self {
            Self::Ps1(_) | Self::Ps2(_) if port > 1 => false,
            Self::Ps1(s) => s.is_analog(port),
            Self::Ps2(p) => p.bus.iop.sio2.pads.get(port).is_some_and(|p| p.analog),
            // (Else its left stick plays as the directions.)
            Self::Cartridge(c) => c.has_stick(port),
        }
    }

    /// Several consoles of cartridges.
    fn is_linked(&self) -> bool {
        matches!(self, Self::Cartridge(c) if c.has_others())
    }

    fn press_analog(&mut self, port: usize) {
        match self {
            Self::Ps1(s) => {
                s.press_analog_button(port);
            }
            Self::Ps2(p) => {
                if let Some(p) = p.bus.iop.sio2.pads.get_mut(port) {
                    p.press_analog_button();
                }
            }
            Self::Cartridge(_) => {}
        }
    }

    /// Runs a frame; its sound goes to `sound`, its drawing to `video`.
    fn frame(&mut self, video: &Handle, sound: &mut Vec<i16>, show: bool) {
        sound.clear();
        match self {
            Self::Ps1(s) => {
                s.run_frame();
                s.take_audio(sound);
                let commands = s.take_gpu_commands_for_replay();
                give(video, show, Draw::Ps1(commands, show.then(|| s.gpu_display())));
            }
            Self::Ps2(p) => {
                if let Some(jit) = &mut p.ee.jit {
                    jit.take_ready();
                }
                p.run(p.bus.frame_cycles());
                if let Some(jit) = &mut p.ee.jit {
                    jit.end_frame();
                }
                if let Some(jit) = &mut p.iop_jit {
                    jit.end_frame();
                }
                p.bus.iop.spu2.drain_output(sound);
                let mut stream = Vec::new();
                p.bus.gif.forward_to(&mut stream);
                give(video, show, Draw::Ps2(p.bus.gs.privileged.clone(), stream, show));
            }
            Self::Cartridge(c) => {
                c.machine.run_frame(now());
                sound.extend(c.machine.take_audio());
                if show {
                    c.show(video);
                }
            }
        }
    }

    fn save(&mut self, video: &Handle) -> Result<Vec<u8>, String> {
        match self {
            Self::Ps1(s) => {
                s.sync_vram();
                Ok(s.save_state())
            }
            Self::Ps2(p) => {
                p.settle();
                let mut stream = Vec::new();
                p.bus.gif.forward_to(&mut stream);
                video.send(Draw::Ps2(p.bus.gs.privileged.clone(), stream, false));
                let core = p.save_core();
                let there = video.ask(Draw::State).ok_or("the graphics card stopped")?;
                let core = Ps2::with_gs_state(&core, &there.state)?;
                Ok(Ps2::pack_state(&core, &there.memory, &there.clut))
            }
            Self::Cartridge(c) => Ok(c.machine.save_state()),
        }
    }

    fn load(&mut self, state: &[u8], video: &Handle) -> Result<(), String> {
        match self {
            Self::Ps1(s) => {
                s.load_state(state).map_err(|e| e.to_string())?;
                texel_native_jit::attach_ps1(s)
            }
            Self::Ps2(p) => {
                p.settle();
                p.load_state(state)?;
                restore_there(p, video);
                draw_elsewhere(p, video);
                compile_ps2(p, video)
            }
            Self::Cartridge(c) => c.machine.load_state(state),
        }?;
        let disc = match self {
            Self::Ps1(s) => s.disc_mut(),
            Self::Ps2(p) => p.bus.iop.cdvd.disc.as_mut().map(|d| &mut d.medium),
            Self::Cartridge(_) => None,
        };
        if let Some(d) = disc {
            d.jumped(false);
        }
        Ok(())
    }

    fn reset(&mut self, bios: &[u8], video: &Handle) -> Result<(), String> {
        match self {
            Self::Ps1(s) => {
                s.reset();
                if let Some(d) = s.disc_mut() {
                    d.jumped(true);
                }
            }
            Self::Ps2(p) => {
                p.settle();
                let disc = p.bus.iop.cdvd.disc.take();
                let cards = std::mem::take(&mut p.bus.iop.sio2.cards);
                **p = Ps2::new(bios);
                p.bus.iop.sio2.cards = cards;
                video.send(Draw::Clear);
                draw_elsewhere(p, video);
                compile_ps2(p, video)?;
                if let Some(mut d) = disc {
                    d.medium.jumped(true);
                    p.insert_disc(d.medium, true)?;
                }
            }
            Self::Cartridge(c) => c.machine.core_mut().reset(),
        }
        Ok(())
    }

    fn change_disc(&mut self, disc: Disc) -> Result<(), String> {
        match self {
            Self::Ps1(s) => {
                s.open_lid();
                s.insert_disc(Some(medium(disc)));
                Ok(())
            }
            Self::Ps2(p) => p.insert_disc(medium(disc), false).map(|_| ()),
            Self::Cartridge(_) => Err("this console has no discs".into()),
        }
    }

    /// What of `new` the console itself is told: the codes refused.
    fn set(&mut self, old: Option<&Settings>, new: &Settings) -> Vec<(String, String)> {
        let changed = |same: fn(&Settings, &Settings) -> bool| old.is_none_or(|o| !same(o, new));
        if let Self::Cartridge(c) = self {
            if changed(|a, b| a.colours == b.colours) {
                c.machine.core_mut().set_look(new.colours);
            }
            if changed(|a, b| a.codes == b.codes) {
                return c.set_codes(&new.codes);
            }
        }
        let Self::Ps1(s) = self else {
            return Vec::new();
        };
        if changed(|a, b| a.scale == b.scale) {
            s.set_resolution_scale(usize::from(new.scale.clamp(1, 4)));
        }
        if changed(|a, b| a.precise == b.precise) {
            s.set_precise_geometry(new.precise);
        }
        if changed(|a, b| a.widescreen == b.widescreen) {
            s.set_widescreen(new.widescreen);
        }
        if changed(|a, b| a.codes == b.codes) {
            return set_codes(s, &new.codes);
        }
        Vec::new()
    }

    fn set_card(&mut self, slot: usize, image: Vec<u8>) -> Result<(), String> {
        match self {
            Self::Ps1(s) => s
                .set_memory_card(slot, Some(Some(image).filter(|i| !i.is_empty())))
                .map_err(|e| e.to_string()),
            Self::Ps2(p) => {
                let image = Some(&image[..]).filter(|i| !i.is_empty());
                p.bus.iop.sio2.cards[slot] = Some(Box::new(texel_ps2::memcard::MemoryCard::new(image)));
                Ok(())
            }
            Self::Cartridge(_) => Err("this console has no memory cards".into()),
        }
    }

    fn card(&self, slot: usize) -> Option<&[u8]> {
        match self {
            Self::Ps1(s) => s.memory_card(slot),
            Self::Ps2(p) => p.bus.iop.sio2.cards[slot].as_ref().map(|c| &c.data[..]),
            Self::Cartridge(_) => None,
        }
    }

    /// In a room, or alone (again).
    fn in_room(&mut self, on: bool, video: &Handle, events: &(dyn Fn(Event) + Send + Sync)) -> Result<(), String> {
        if let Self::Cartridge(c) = self {
            // (The room's other consoles come and go with the room.)
            c.unlink_all(events);
            c.aim(None, Shape::Own);
            c.machine.set_together(on);
            c.machine.core_mut().point_with(c.pointer.filter(|_| !on));
            return Ok(());
        }
        if on {
            // Every member has a card in each slot: a blank one, not kept.
            for slot in 0..2 {
                if self.card(slot).is_none() {
                    self.set_card(slot, Vec::new())?;
                }
            }
        }
        if let Self::Ps1(s) = self {
            // Rollback keeps the native picture every frame: drawn here.
            if on {
                s.set_gpu_deferred(None);
            } else {
                defer(s, video);
            }
        }
        Ok(())
    }

    /// The memory cards written since the last call; a cartridge's memory
    /// once the game is done writing, or `now`.
    fn cards(&mut self, events: &(dyn Fn(Event) + Send + Sync), now: bool) {
        if let Self::Cartridge(c) = self {
            return c.saves(events, now);
        }
        for slot in 0..2 {
            let image = match self {
                Self::Ps1(s) => s.memory_card_if_written(slot).map(<[u8]>::to_vec),
                Self::Ps2(p) => p.bus.iop.sio2.cards[slot]
                    .as_mut()
                    .and_then(|c| c.take_written().map(<[u8]>::to_vec)),
                Self::Cartridge(_) => None,
            };
            if let Some(image) = image {
                events(Event::Card { slot, image });
            }
        }
    }
}

fn set_codes(s: &mut System, codes: &Codes) -> Vec<(String, String)> {
    s.set_overclock(codes.overclock.unwrap_or(100));
    s.set_ram_size((codes.ram_mib.unwrap_or(2) as usize) << 20);
    s.set_codes(&codes.codes)
}

/// The machine, for a room's session.
struct Seat<'a> {
    machine: &'a mut Machine,
    video: &'a Handle,
    sound: &'a mut Vec<i16>,
    show: bool,
    /// The PlayStation as it was, by slot (`netplay`'s rollback).
    rewinds: &'a mut Vec<Rewind>,
}

impl netplay::Machine for Seat<'_> {
    fn pal(&self) -> bool {
        self.machine.pal()
    }
    fn hold(&mut self, port: usize, pad: Pad) {
        self.machine.hold(port, pad);
    }
    fn press_analog(&mut self, port: usize) {
        self.machine.press_analog(port);
    }
    fn sing(&mut self, rate: u32, samples: &[i16]) {
        if let Machine::Ps2(p) = self.machine {
            p.microphone_samples(rate, samples.as_chunks().0.to_vec());
        }
    }
    fn frame(&mut self) {
        self.machine.frame(self.video, self.sound, self.show);
    }
    fn again(&mut self) {
        match self.machine {
            // (Its drawing goes with the next frame's.)
            Machine::Ps1(s) => {
                s.run_frame();
                s.take_audio(&mut Vec::new());
            }
            _ => self.machine.frame(self.video, &mut Vec::new(), false),
        }
    }
    fn checksum(&mut self) -> u32 {
        match self.machine {
            Machine::Ps1(s) => {
                s.sync_vram();
                fold(s.state_checksum())
            }
            Machine::Ps2(p) => p.checksum(),
            Machine::Cartridge(c) => c.machine.checksum(),
        }
    }
    fn save(&mut self) -> Result<Vec<u8>, String> {
        self.machine.save(self.video)
    }
    fn load(&mut self, state: &[u8]) -> Result<(), String> {
        self.machine.load(state, self.video)
    }
    fn card(&self, slot: usize) -> Vec<u8> {
        self.machine.card(slot).map(<[u8]>::to_vec).unwrap_or_default()
    }
    fn set_card(&mut self, slot: usize, image: Vec<u8>) -> Result<(), String> {
        self.machine.set_card(slot, image)
    }
    fn keep(&mut self, slot: usize) {
        match self.machine {
            Machine::Ps1(s) => {
                if self.rewinds.len() <= slot {
                    self.rewinds.resize_with(slot + 1, Rewind::default);
                }
                s.sync_vram();
                s.save_rewind(&mut self.rewinds[slot]);
            }
            Machine::Cartridge(c) => c.machine.keep(slot),
            Machine::Ps2(_) => {}
        }
    }
    fn back(&mut self, slot: usize) -> Result<(), String> {
        match (&mut *self.machine, self.rewinds.get(slot)) {
            (Machine::Ps1(s), Some(r)) => s.load_rewind(r).map_err(|e| e.to_string()),
            (Machine::Cartridge(c), _) => c.machine.back_to(slot),
            _ => Err("no state kept there".into()),
        }
    }
    fn kept_checksum(&self, slot: usize) -> Option<u32> {
        if let Machine::Cartridge(c) = &*self.machine {
            return c.machine.kept_checksum(slot);
        }
        let r = self.rewinds.get(slot).filter(|r| r.is_set())?;
        Some(fold(r.checksum()))
    }
    fn redraw(&mut self) {
        if let Machine::Ps1(s) = self.machine {
            s.redraw_gpu_held();
        }
    }
    fn release(&mut self) {
        if let Machine::Ps1(s) = self.machine {
            s.set_gpu_held(false);
        }
    }
    fn may_lack(&self) -> bool {
        matches!(self.machine, Machine::Cartridge(_))
    }
}

impl Seat<'_> {
    /// In a room, each member says what its cartridge has saved, and the host
    /// links and takes away what the room did. `c`: the machine's cartridge.
    fn links(&mut self, s: &mut Session, events: &(dyn Fn(Event) + Send + Sync)) {
        let Machine::Cartridge(c) = &mut *self.machine else {
            return;
        };
        let paks = c.senses.pak.is_some();
        let linked = c.machine.linked();
        let epoch = s.epoch();
        for o in c.others.iter_mut().filter(|o| o.mine && !linked.contains(&o.id)) {
            if o.brought != Some(epoch) {
                o.brought = Some(epoch);
                s.bring(o.id, o.save.clone());
            }
        }
        if !s.is_host() || !s.started() {
            return c.tell(events, None);
        }
        let wanted: Vec<(u32, u8, bool)> = c.others.iter().map(|o| (o.id, o.by, o.failed)).collect();
        for id in linked.iter().filter(|id| wanted.iter().all(|w| w.0 != **id)) {
            s.change(self, |m| m.with(|c| c.machine.unplug(*id)));
            let Machine::Cartridge(c) = &mut *self.machine else {
                return;
            };
            if !paks {
                let k = linked.iter().position(|l| l == id).map_or(1, |k| k + 1);
                s.unlinked(k, c.machine.linked().len());
            }
        }
        let mut error = None;
        for (id, by, _) in wanted.into_iter().filter(|w| !w.2 && !linked.contains(&w.0)) {
            let Some(save) = s.brought(id) else { continue };
            let mut done = Ok(());
            // (In the controller that member plays with.)
            let port = s.port_of(by).filter(|_| paks);
            s.change(self, |m| {
                m.with(|c| {
                    if let Some(port) = port {
                        c.machine.core_mut().place_next(port);
                    }
                    done = c.machine.plug(id, &save);
                });
            });
            self.with(|c| {
                if done.is_ok() {
                    if !paks {
                        s.linked(c.machine.linked().len(), by);
                    }
                } else if let Some(o) = c.others.iter_mut().find(|o| o.id == id) {
                    o.failed = true;
                }
            });
            error = error.or(done.err());
        }
        self.with(|c| c.tell(events, error));
    }

    fn with(&mut self, f: impl FnOnce(&mut Cartridge)) {
        if let Machine::Cartridge(c) = &mut *self.machine {
            f(c);
        }
    }
}

const LINKED: &str = "not while consoles are linked";

/// A room plays a cartridge without codes: each member would need them.
fn without_codes(s: &Settings) -> Settings {
    Settings {
        codes: Codes::default(),
        ..s.clone()
    }
}

/// A checksum as the room's members compare it.
fn fold(h: u64) -> u32 {
    (h ^ (h >> 32)) as u32
}

/// A frame shown waits for room; others (going fast) only add to it.
fn give(video: &Handle, show: bool, d: Draw) {
    if show { video.frame(d) } else { video.send(d) }
}

fn compress(state: &[u8]) -> Result<Vec<u8>, String> {
    let mut z = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    z.write_all(state).and_then(|()| z.finish()).map_err(|e| e.to_string())
}

/// A state as it was before `compress`, or never compressed.
fn expand(state: Vec<u8>) -> Result<Vec<u8>, String> {
    if !state.starts_with(&[0x1f, 0x8b]) {
        return Ok(state);
    }
    let mut out = Vec::new();
    flate2::read::GzDecoder::new(&state[..])
        .read_to_end(&mut out)
        .map_err(|e| format!("a damaged state: {e}"))?;
    Ok(out)
}

pub fn run(
    mut game: Game,
    from: &Receiver<Do>,
    video: &Handle,
    hands: &Hands,
    events: &(dyn Fn(Event) + Send + Sync),
) -> Result<(), String> {
    let renderer = video.ready()?;
    let mut machine = Machine::new(&mut game, video)?;
    let mut settings = game.settings.clone();
    let look = |s: &Settings, hidden: Option<Half>| {
        video.send(Draw::Look(Look {
            smooth: s.smooth,
            shape: s.shape,
            hidden: hidden.map_or(0, |h| h as u32 + 1),
        }));
    };
    look(&settings, None);
    let refused = |r: Vec<(String, String)>| {
        if !r.is_empty() {
            events(Event::CodesRefused(r));
        }
    };
    refused(machine.set(None, &settings));
    if let Some(state) = game.state.take() {
        machine.load(&expand(state)?, video)?;
    }
    let senses = match &machine {
        Machine::Cartridge(c) => c.senses,
        _ => cartridge::Senses::default(),
    };
    events(Event::Started { renderer, senses });
    let mut ratio = crate::video::TELEVISION;

    let playing = pads::Playing::new();
    let mut sound = Sound::open(machine.rate(), settings.volume);
    let mut samples = Vec::new();
    let (mut paused, mut fast) = (false, false);
    let mut next = Instant::now();
    let mut shown = Instant::now();
    let mut cards = Instant::now();
    let (mut second, mut frames) = (Instant::now(), 0);
    let mut session: Option<Session> = None;
    let mut rewinds = Vec::new();
    let mut status = None;
    let mut hidden = None;
    // The session waits for the others: for its messages first.
    let mut waits = false;
    loop {
        // What is asked, between frames.
        loop {
            let d = if paused {
                match from.recv_timeout(CARDS_EVERY) {
                    Ok(d) => d,
                    Err(RecvTimeoutError::Timeout) => {
                        machine.cards(events, true);
                        continue;
                    }
                    Err(RecvTimeoutError::Disconnected) => Do::Stop,
                }
            } else {
                let d = if std::mem::take(&mut waits) {
                    from.recv_timeout(Duration::from_millis(2))
                } else {
                    from.try_recv().map_err(|e| match e {
                        TryRecvError::Empty => RecvTimeoutError::Timeout,
                        TryRecvError::Disconnected => RecvTimeoutError::Disconnected,
                    })
                };
                match d {
                    Ok(d) => d,
                    Err(RecvTimeoutError::Timeout) => break,
                    Err(RecvTimeoutError::Disconnected) => Do::Stop,
                }
            };
            let in_step = session.as_ref().is_some_and(|s| s.started() || s.waiting());
            match d {
                // (The host's console, with the cartridge in it.)
                Do::Reset if in_step && matches!(machine, Machine::Cartridge(_)) => {
                    if let Some(s) = &mut session {
                        let mut seat = Seat {
                            machine: &mut machine,
                            video,
                            sound: &mut samples,
                            show: false,
                            rewinds: &mut rewinds,
                        };
                        s.change(&mut seat, |m| m.with(|c| c.machine.core_mut().reset_first()));
                    }
                }
                // The others would wait too.
                Do::Pause(_) | Do::Reset | Do::Load(..) | Do::Disc(..) if in_step => {}
                Do::Room(room, out) => {
                    if session.as_ref().is_none_or(Session::ended) {
                        machine.in_room(true, video, events)?;
                        if let Machine::Cartridge(_) = machine {
                            machine.set(None, &without_codes(&settings));
                        }
                    }
                    pads::together(true);
                    let lockstep = match &machine {
                        Machine::Ps1(_) => false,
                        Machine::Ps2(_) => true,
                        Machine::Cartridge(c) => c.machine.core().is_heavy(),
                    };
                    let mut joined = Session::new(room, lockstep, out);
                    if let Machine::Cartridge(c) = &machine
                        && c.senses.four
                    {
                        joined.pads = PORTS;
                    }
                    session = Some(joined);
                    (paused, fast) = (false, false);
                    if let Some(s) = &mut sound {
                        s.pause(false);
                    }
                    next = Instant::now();
                }
                Do::Net(msg) => {
                    if let Some(s) = &mut session {
                        s.receive(
                            msg,
                            &mut Seat {
                                machine: &mut machine,
                                video,
                                sound: &mut samples,
                                show: false,
                                rewinds: &mut rewinds,
                            },
                        )?;
                    }
                }
                Do::Pause(on) => {
                    paused = on;
                    if let Some(s) = &mut sound {
                        s.pause(on);
                    }
                    for port in 0..PORTS {
                        pads::rumble(port, 0, 0);
                    }
                    if on {
                        machine.cards(events, true);
                    }
                    next = Instant::now();
                    (second, frames) = (next, 0);
                }
                Do::Fast(on) => {
                    fast = on && !in_step;
                    next = Instant::now();
                }
                Do::Light(light) if session.is_none() => {
                    if let Machine::Cartridge(c) = &mut machine {
                        c.machine.core_mut().set_light(light);
                    }
                }
                // (The others would not know.)
                Do::Light(_) => {}
                Do::Point(pointer) => {
                    if let Machine::Cartridge(c) = &mut machine {
                        c.pointer = pointer;
                        if session.is_none() {
                            c.machine.core_mut().point_with(pointer);
                        }
                    }
                }
                // (The others would not know.)
                Do::Pak(..) if session.is_some() => {}
                Do::Pak(port, name) => {
                    if let Machine::Cartridge(c) = &mut machine {
                        c.machine.core_mut().set_pak(port, &name);
                    }
                }
                Do::Wireless(on) => match &mut session {
                    Some(s) if s.is_host() => {
                        let mut seat = Seat {
                            machine: &mut machine,
                            video,
                            sound: &mut samples,
                            show: false,
                            rewinds: &mut rewinds,
                        };
                        s.change(&mut seat, |m| m.with(|c| c.machine.set_wireless(on)));
                    }
                    // (Its host chooses.)
                    Some(_) => {}
                    None => {
                        if let Machine::Cartridge(c) = &mut machine {
                            c.machine.set_wireless(on);
                            c.tell(events, None);
                        }
                    }
                },
                Do::Cards(file, told) => {
                    let mut done = Err("its host shows the cards".to_owned());
                    match &mut session {
                        Some(s) if s.is_host() => {
                            let mut seat = Seat {
                                machine: &mut machine,
                                video,
                                sound: &mut samples,
                                show: false,
                                rewinds: &mut rewinds,
                            };
                            s.change(&mut seat, |m| {
                                m.with(|c| done = c.machine.core_mut().show_cards(&file));
                            });
                        }
                        Some(_) => {}
                        None => {
                            if let Machine::Cartridge(c) = &mut machine {
                                done = c.machine.core_mut().show_cards(&file);
                            }
                        }
                    }
                    told(done);
                }
                Do::Link(second) => {
                    if let Machine::Cartridge(c) = &mut machine {
                        c.link(*second, session.is_some(), events);
                        if let Some(s) = &mut session {
                            s.no_longer_lacks();
                        }
                    }
                }
                Do::Unlink(id) => {
                    if let Machine::Cartridge(c) = &mut machine {
                        c.unlink(id, session.is_some(), events);
                    }
                }
                Do::Set(new) if session.is_some() && matches!(machine, Machine::Cartridge(_)) => {
                    // (Its codes wait for the room's end.)
                    machine.set(Some(&without_codes(&settings)), &without_codes(&new));
                    look(&new, hidden);
                    if let Some(s) = &mut sound {
                        s.set_volume(new.volume);
                    }
                    settings = new;
                }
                Do::Set(new) => {
                    refused(machine.set(Some(&settings), &new));
                    if (new.smooth, new.shape) != (settings.smooth, settings.shape) {
                        look(&new, hidden);
                    }
                    if let Some(s) = &mut sound {
                        s.set_volume(new.volume);
                    }
                    settings = new;
                }
                Do::Save(done) if machine.is_linked() => done(Err(LINKED.into())),
                Do::Load(_, done) if machine.is_linked() => done(Err(LINKED.into())),
                Do::Save(done) => {
                    let state = machine.save(video);
                    let picture = video.ask(Draw::Picture).and_then(Result::ok);
                    // The game goes on meanwhile.
                    let work = move || {
                        done(state.and_then(|s| {
                            Ok(Saved {
                                state: compress(&s)?,
                                picture,
                            })
                        }));
                    };
                    if let Err(e) = std::thread::Builder::new().name("state".into()).spawn(work) {
                        tracing::error!(error = %e, "saving a state");
                    }
                    next = Instant::now();
                }
                Do::Load(state, done) => {
                    done(expand(state).and_then(|s| machine.load(&s, video)));
                    refused(machine.set(None, &settings));
                    next = Instant::now();
                }
                Do::Picture(done) => {
                    done(
                        video
                            .ask(Draw::Picture)
                            .unwrap_or_else(|| Err("the graphics card stopped".into())),
                    );
                }
                Do::Reset => {
                    machine.reset(&game.bios, video)?;
                    refused(machine.set(None, &settings));
                }
                Do::Disc(disc, done) => done(machine.change_disc(disc)),
                Do::Analog(port) => match &mut session {
                    Some(s) if in_step => s.press_analog(),
                    _ => machine.press_analog(port),
                },
                Do::Stop => {
                    machine.cards(events, true);
                    drop(playing);
                    return Ok(());
                }
            }
        }

        if let Some(s) = &mut session {
            s.tick();
            let now = s.status();
            if status.as_ref() != Some(&now) {
                events(Event::Room(now.clone()));
                status = Some(now);
            }
            Seat {
                machine: &mut machine,
                video,
                sound: &mut samples,
                show: false,
                rewinds: &mut rewinds,
            }
            .links(s, events);
            if s.hidden() != hidden {
                hidden = s.hidden();
                look(&settings, hidden);
            }
            if s.waiting() {
                waits = true;
                next = Instant::now();
                continue;
            }
            // The room is gone: a host plays on, alone.
            if !s.started() {
                session = None;
                pads::together(false);
                rewinds.clear();
                status = None;
                machine.in_room(false, video, events)?;
                if let Machine::Cartridge(_) = machine {
                    refused(machine.set(None, &settings));
                }
            }
        }
        if let Machine::Cartridge(c) = &mut machine {
            if n64::is_lost(&mut c.machine) {
                c.saves(events, true);
                return Err("the graphics card stopped: start the game again".into());
            }
            let count = if c.has_others() {
                1 + c.machine.linked().len()
            } else {
                1
            };
            if let Some(s) = &session {
                // Who plays on one console sees and hears that one.
                let mine = s.mine();
                let mut mine = (0..count).filter(|k| mine.get(*k) == Some(&true));
                c.machine.show(match (mine.next(), mine.next()) {
                    (Some(k), None) if count > 1 => Shown::One(k),
                    _ => Shown::All,
                });
            } else {
                c.machine.show(Shown::All);
                let players = if c.senses.four { PORTS } else { count.max(2) };
                if pads::players() != players {
                    pads::set_players(players);
                }
                c.aim(*lock(&hands.aim), settings.shape);
                c.mouse(&hands.mouse, settings.shape);
            }
            if c.ratio() != ratio {
                ratio = c.ratio();
                events(Event::Ratio(ratio));
            }
        }

        // On time: slept until shortly before, then waited for closely.
        let now = Instant::now();
        let hurry = fast || session.as_ref().is_some_and(|s| s.behind() > 0);
        // (`fast` is off in a room.)
        let paced = fast && matches!(machine, Machine::Cartridge(_));
        if (!hurry || paced) && now < next {
            let left = next - now;
            if left > Duration::from_micros(300) {
                std::thread::sleep(left - Duration::from_micros(200));
                continue;
            }
            while Instant::now() < next {
                std::hint::spin_loop();
            }
        }
        let show = !hurry || shown.elapsed() >= FAST_SHOWS_EVERY;
        let held = |port: usize, machine: &Machine, plays: usize| {
            let mut pad = pads::held(port);
            if port == pads::keyboard() {
                pad = pad.with(*lock(&hands.keys));
                let [x, y] = lock(&hands.mouse).take(Instant::now());
                pad = pad.with(Pad {
                    axes: [128, 128, x, y],
                    ..Pad::default()
                });
            }
            // Nothing else reads the left stick on a controller without: it
            // plays as the directions.
            if !machine.analog(plays) {
                let [x, y, ..] = pad.axes;
                let to = |on: bool, bit: u16| if on { 1 << bit } else { 0 };
                pad.buttons |= to(y < 64, 4) | to(x > 192, 5) | to(y > 192, 6) | to(x < 64, 7);
            }
            pad
        };
        // (The others would not go back.)
        let back = if session.is_some() { 0 } else { machine.back() };
        if back != 0 && (0..2).any(|p| held(p, &machine, p).buttons & back != 0) {
            let mut pause = BACK_EVERY;
            if let Machine::Cartridge(c) = &mut machine {
                pause = Duration::from_secs_f64(c.machine.rewind_pause() / 1000.0);
                if c.machine.rewind() {
                    c.show(video);
                }
            }
            next = Instant::now() + pause;
            (second, frames) = (next, 0);
            continue;
        }
        let step = if let Some(s) = &mut session {
            // One player a computer: the first controller here, whichever it
            // is there.
            s.input = held(0, &machine, s.mine().iter().position(|m| *m).unwrap_or(0));
            s.step(&mut Seat {
                machine: &mut machine,
                video,
                sound: &mut samples,
                show,
                rewinds: &mut rewinds,
            })
        } else {
            for port in 0..pads::players() {
                let pad = held(port, &machine, port);
                machine.hold(port, pad);
            }
            machine.frame(video, &mut samples, show);
            Step::Ran
        };
        if step == Step::Waits {
            waits = true;
            continue;
        }
        if show && step == Step::Ran {
            shown = Instant::now();
        }
        if let Some(s) = &session {
            let mine = s.mine();
            let (small, large) = (0..PORTS)
                .filter(|p| mine[*p])
                .map(|p| machine.rumble(p))
                .fold((0, 0), |a, b| (a.0.max(b.0), a.1.max(b.1)));
            pads::rumble(0, small, large);
        } else {
            for port in 0..PORTS {
                let (small, large) = machine.rumble(port);
                pads::rumble(port, small, large);
            }
        }
        if let Some(s) = &mut sound
            && !hurry
        {
            s.play(&samples);
        }
        let times = if paced { FAST_CARTRIDGE } else { 1.0 };
        next += Duration::from_secs_f64(1.0 / machine.pace() / times);
        let now = Instant::now();
        // Too late to catch up: from here.
        if now > next + Duration::from_millis(60) {
            next = now;
        }
        if cards.elapsed() >= CARDS_EVERY {
            cards = now;
            machine.cards(events, false);
        }
        frames += u32::from(step == Step::Ran);
        let since = second.elapsed();
        if since >= Duration::from_secs(1) {
            events(Event::Speed {
                fps: frames as f32 / since.as_secs_f32(),
                full: machine.pace() as f32,
                size: video.size(),
            });
            (second, frames) = (now, 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[global_allocator]
    static HEAP: texel_native_jit::window::Heap = texel_native_jit::window::Heap;

    #[test]
    fn states_come_back_compressed_or_not() {
        let state: Vec<u8> = (0..100_000u32).map(|i| (i >> 5) as u8).collect();
        let small = compress(&state).unwrap();
        assert!(small.len() < state.len() / 4);
        assert_eq!(expand(small.clone()).unwrap(), state);
        assert_eq!(expand(state.clone()).unwrap(), state);
        assert!(expand(small[..small.len() / 2].to_vec()).is_err());
    }

    /// A game is the same, picture and all, whether VU1's thread gives what
    /// it draws to the drawing thread or to the console's, a state loaded on
    /// the way. `TEXEL_PLAY`: BIOS|DISC|STATE.
    #[test]
    #[ignore = "needs TEXEL_PLAY and a graphics card"]
    fn vu1_drawing_directly_changes_nothing() {
        let play = std::env::var("TEXEL_PLAY").expect("TEXEL_PLAY");
        let [bios, disc, state] = play.split('|').collect::<Vec<_>>()[..] else {
            panic!("BIOS|DISC|STATE");
        };
        let state = expand(std::fs::read(state).unwrap()).unwrap();
        let run = |direct: bool| {
            let index = std::env::temp_dir().join("texel-play-index");
            let found = texel_library::scan::open_file(
                texel_library::scan::Console::Ps2,
                disc.as_ref(),
                &index,
                &Default::default(),
            );
            let mut game = Game {
                console: Platform::Ps2,
                cartridge: None,
                bios: std::fs::read(bios).unwrap(),
                program: None,
                disc: Some(crate::disc::from_library(&found[0], None).unwrap()),
                cards: [None, None],
                state: None,
                microphones: false,
                settings: Settings::default(),
            };
            let video = Handle::spawn(Platform::Ps2);
            video.ready().unwrap();
            let mut machine = Machine::new(&mut game, &video).unwrap();
            let mut seen = Vec::new();
            let mut state = state.clone();
            for turn in 0..3 {
                machine.load(&state, &video).unwrap();
                let Machine::Ps2(p) = &mut machine else { unreachable!() };
                if !direct {
                    texel_native_jit::thread_vu1(p, None);
                }
                let started = Instant::now();
                for _ in 0..100 {
                    machine.frame(&video, &mut Vec::new(), true);
                }
                println!("direct {direct}, turn {turn}: {:?} for 100 frames", started.elapsed());
                state = machine.save(&video).unwrap();
                let there = video.ask(Draw::State).unwrap();
                let Machine::Ps2(p) = &machine else { unreachable!() };
                seen.push((
                    p.ee.cycles,
                    p.ee.pc,
                    p.ee.gpr,
                    p.bus.ram.clone(),
                    there.memory,
                    there.clut,
                ));
            }
            video.stop();
            seen
        };
        let (a, b) = (run(true), run(false));
        for (k, (a, b)) in a.iter().zip(&b).enumerate() {
            assert!((a.0, a.1, a.2) == (b.0, b.1, b.2), "turn {k}: the EE");
            assert!(a.3 == b.3, "turn {k}: memory");
            assert!(a.4 == b.4 && a.5 == b.5, "turn {k}: the GS's memory");
        }
    }
}
