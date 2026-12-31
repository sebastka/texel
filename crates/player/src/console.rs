//! The console's thread: runs the machine a frame at a time, on time, and
//! does what the application asks between frames.

use std::io::{Read, Write};
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError};
use std::time::{Duration, Instant};

use texel_disc::FileReader;
use texel_library::scan::Console;
use texel_ps1::{Rewind, System};
use texel_ps2::Ps2;
use texel_ps2::gs::Rendering;

use crate::mouse::Mouse;
use crate::netplay::{self, Half, Session, Step};
use crate::pads::{self, Pad};
use crate::sound::Sound;
use crate::video::{Draw, GsState, Handle, Look};
use crate::{Codes, Disc, Do, Event, Game, Saved, Settings, lock};

/// Memory cards are saved so often, when written.
const CARDS_EVERY: Duration = Duration::from_secs(1);
/// Going fast, pictures shown so often.
const FAST_SHOWS_EVERY: Duration = Duration::from_millis(15);

enum Machine {
    Ps1(Box<System>),
    Ps2(Box<Ps2>),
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
        let cards = std::mem::take(&mut game.cards);
        let disc = game.disc.take().map(medium);
        match game.console {
            Console::Ps1 => {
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
            Console::Ps2 => {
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
        }
    }

    fn rate(&self) -> u32 {
        match self {
            Self::Ps1(_) => 44_100,
            Self::Ps2(_) => 48_000,
        }
    }

    fn pal(&self) -> bool {
        match self {
            Self::Ps1(s) => s.is_pal(),
            Self::Ps2(p) => p.bus.pal(),
        }
    }

    /// Frames a second.
    fn pace(&self) -> f64 {
        if self.pal() { 49.76 } else { 59.83 }
    }

    fn hold(&mut self, port: usize, pad: Pad) {
        match self {
            Self::Ps1(s) => {
                s.set_buttons(port, pad.buttons);
                s.set_axes(port, pad.axes);
            }
            Self::Ps2(p) => p.set_pad(port, pad.buttons, pad.axes),
        }
    }

    fn rumble(&self, port: usize) -> (u8, u8) {
        match self {
            Self::Ps1(s) => s.rumble(port),
            Self::Ps2(p) => p.bus.iop.sio2.pads.get(port).map_or((0, 0), |p| p.rumble),
        }
    }

    fn analog(&self, port: usize) -> bool {
        match self {
            Self::Ps1(s) => s.is_analog(port),
            Self::Ps2(p) => p.bus.iop.sio2.pads.get(port).is_some_and(|p| p.analog),
        }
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
        }?;
        let disc = match self {
            Self::Ps1(s) => s.disc_mut(),
            Self::Ps2(p) => p.bus.iop.cdvd.disc.as_mut().map(|d| &mut d.medium),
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
        }
    }

    /// What of `new` the console itself is told: the codes refused.
    fn set(&mut self, old: Option<&Settings>, new: &Settings) -> Vec<(String, String)> {
        let Self::Ps1(s) = self else {
            return Vec::new();
        };
        let changed = |same: fn(&Settings, &Settings) -> bool| old.is_none_or(|o| !same(o, new));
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
        }
    }

    fn card(&self, slot: usize) -> Option<&[u8]> {
        match self {
            Self::Ps1(s) => s.memory_card(slot),
            Self::Ps2(p) => p.bus.iop.sio2.cards[slot].as_ref().map(|c| &c.data[..]),
        }
    }

    /// In a room, or alone (again).
    fn in_room(&mut self, on: bool, video: &Handle) -> Result<(), String> {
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

    /// The memory cards written since the last call.
    fn cards(&mut self, events: &(dyn Fn(Event) + Send + Sync)) {
        for slot in 0..2 {
            let image = match self {
                Self::Ps1(s) => s.memory_card_if_written(slot).map(<[u8]>::to_vec),
                Self::Ps2(p) => p.bus.iop.sio2.cards[slot]
                    .as_mut()
                    .and_then(|c| c.take_written().map(<[u8]>::to_vec)),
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
            Machine::Ps2(_) => self.machine.frame(self.video, &mut Vec::new(), false),
        }
    }
    fn checksum(&mut self) -> u32 {
        match self.machine {
            Machine::Ps1(s) => {
                s.sync_vram();
                fold(s.state_checksum())
            }
            Machine::Ps2(p) => p.checksum(),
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
        if let Machine::Ps1(s) = self.machine {
            if self.rewinds.len() <= slot {
                self.rewinds.resize_with(slot + 1, Rewind::default);
            }
            s.sync_vram();
            s.save_rewind(&mut self.rewinds[slot]);
        }
    }
    fn back(&mut self, slot: usize) -> Result<(), String> {
        match (&mut *self.machine, self.rewinds.get(slot)) {
            (Machine::Ps1(s), Some(r)) => s.load_rewind(r).map_err(|e| e.to_string()),
            _ => Err("no state kept there".into()),
        }
    }
    fn kept_checksum(&self, slot: usize) -> Option<u32> {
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
    keys: &Mutex<Pad>,
    mouse: &Mutex<Mouse>,
    events: &(dyn Fn(Event) + Send + Sync),
) -> Result<(), String> {
    let renderer = video.ready()?;
    let mut machine = Machine::new(&mut game, video)?;
    let mut settings = game.settings.clone();
    let look = |s: &Settings, hidden: Option<Half>| {
        video.send(Draw::Look(Look {
            smooth: s.smooth,
            ratio: s.ratio,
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
    events(Event::Started { renderer });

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
                        machine.cards(events);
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
                // The others would wait too.
                Do::Pause(_) | Do::Reset | Do::Load(..) | Do::Disc(..) if in_step => {}
                Do::Room(room, out) => {
                    if session.is_none() {
                        machine.in_room(true, video)?;
                    }
                    pads::together(true);
                    session = Some(Session::new(room, matches!(machine, Machine::Ps2(_)), out));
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
                    for port in 0..2 {
                        pads::rumble(port, 0, 0);
                    }
                    if on {
                        machine.cards(events);
                    }
                    next = Instant::now();
                    (second, frames) = (next, 0);
                }
                Do::Fast(on) => {
                    fast = on && !in_step;
                    next = Instant::now();
                }
                Do::Set(new) => {
                    refused(machine.set(Some(&settings), &new));
                    if (new.smooth, new.ratio) != (settings.smooth, settings.ratio) {
                        look(&new, hidden);
                    }
                    if let Some(s) = &mut sound {
                        s.set_volume(new.volume);
                    }
                    settings = new;
                }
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
                    machine.cards(events);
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
                machine.in_room(false, video)?;
            }
        }

        // On time: slept until shortly before, then waited for closely.
        let now = Instant::now();
        let hurry = fast || session.as_ref().is_some_and(|s| s.behind() > 0);
        if !hurry && now < next {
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
                pad = pad.with(*lock(keys));
                let [x, y] = lock(mouse).take(Instant::now());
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
        let step = if let Some(s) = &mut session {
            // One player a computer: the first controller here, whichever it
            // is there.
            s.input = held(0, &machine, usize::from(s.mine()[1] && !s.mine()[0]));
            s.step(&mut Seat {
                machine: &mut machine,
                video,
                sound: &mut samples,
                show,
                rewinds: &mut rewinds,
            })
        } else {
            for port in 0..2 {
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
            let (small, large) = (0..2)
                .filter(|p| mine[*p])
                .map(|p| machine.rumble(p))
                .fold((0, 0), |a, b| (a.0.max(b.0), a.1.max(b.1)));
            pads::rumble(0, small, large);
        } else {
            for port in 0..2 {
                let (small, large) = machine.rumble(port);
                pads::rumble(port, small, large);
            }
        }
        if let Some(s) = &mut sound
            && !hurry
        {
            s.play(&samples);
        }
        next += Duration::from_secs_f64(1.0 / machine.pace());
        let now = Instant::now();
        // Too late to catch up: from here.
        if now > next + Duration::from_millis(60) {
            next = now;
        }
        if cards.elapsed() >= CARDS_EVERY {
            cards = now;
            machine.cards(events);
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
            let found = texel_library::scan::open_file(Console::Ps2, disc.as_ref(), &index, &Default::default());
            let mut game = Game {
                console: Console::Ps2,
                bios: std::fs::read(bios).unwrap(),
                disc: Some(crate::disc::from_library(&found[0], None).unwrap()),
                cards: [None, None],
                state: None,
                microphones: false,
                settings: Settings::default(),
            };
            let video = Handle::spawn(Console::Ps2);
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
