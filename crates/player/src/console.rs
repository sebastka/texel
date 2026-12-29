//! The console's thread: runs the machine a frame at a time, on time, and
//! does what the application asks between frames.

use std::io::{Read, Write};
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError};
use std::time::{Duration, Instant};

use texel_disc::FileReader;
use texel_library::scan::Console;
use texel_ps1::System;
use texel_ps2::Ps2;
use texel_ps2::gs::Rendering;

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
    bus.gs.rendering = Rendering::Record;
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

fn compile_ps2(ps2: &mut Ps2) -> Result<(), String> {
    texel_native_jit::attach_ps2(ps2)?;
    texel_native_jit::thread_vu1(ps2);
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
                let v = video.clone();
                system.set_gpu_deferred(Some(Box::new(move |commands, vram| {
                    v.send(Draw::Ps1(commands, None));
                    if let Some(there) = v.ask(Draw::Vram)
                        && there.len() == vram.len()
                    {
                        vram.copy_from_slice(&there);
                    }
                })));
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
                compile_ps2(&mut ps2)?;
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
                compile_ps2(p)
            }
        }
    }

    fn reset(&mut self, bios: &[u8], video: &Handle) -> Result<(), String> {
        match self {
            Self::Ps1(s) => s.reset(),
            Self::Ps2(p) => {
                p.settle();
                let disc = p.bus.iop.cdvd.disc.take();
                let cards = std::mem::take(&mut p.bus.iop.sio2.cards);
                **p = Ps2::new(bios);
                p.bus.iop.sio2.cards = cards;
                video.send(Draw::Clear);
                draw_elsewhere(p, video);
                compile_ps2(p)?;
                if let Some(d) = disc {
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
    keys: &Mutex<[Pad; 2]>,
    events: &(dyn Fn(Event) + Send + Sync),
) -> Result<(), String> {
    let renderer = video.ready()?;
    let mut machine = Machine::new(&mut game, video)?;
    let mut settings = game.settings.clone();
    let look = |s: &Settings| {
        video.send(Draw::Look(Look {
            smooth: s.smooth,
            ratio: s.ratio,
        }));
    };
    look(&settings);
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
                match from.try_recv() {
                    Ok(d) => d,
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => Do::Stop,
                }
            };
            match d {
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
                    fast = on;
                    next = Instant::now();
                }
                Do::Set(new) => {
                    refused(machine.set(Some(&settings), &new));
                    if (new.smooth, new.ratio) != (settings.smooth, settings.ratio) {
                        look(&new);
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
                Do::Analog(port) => machine.press_analog(port),
                Do::Stop => {
                    machine.cards(events);
                    drop(playing);
                    return Ok(());
                }
            }
        }

        // On time: slept until shortly before, then waited for closely.
        let now = Instant::now();
        if !fast && now < next {
            let left = next - now;
            if left > Duration::from_micros(300) {
                std::thread::sleep(left - Duration::from_micros(200));
                continue;
            }
            while Instant::now() < next {
                std::hint::spin_loop();
            }
        }
        for port in 0..2 {
            let mut pad = pads::held(port).with(lock(keys)[port]);
            // Nothing else reads the left stick on a controller without: it
            // plays as the directions.
            if !machine.analog(port) {
                let [x, y, ..] = pad.axes;
                let to = |on: bool, bit: u16| if on { 1 << bit } else { 0 };
                pad.buttons |= to(y < 64, 4) | to(x > 192, 5) | to(y > 192, 6) | to(x < 64, 7);
            }
            machine.hold(port, pad);
        }
        let show = !fast || shown.elapsed() >= FAST_SHOWS_EVERY;
        if show {
            shown = Instant::now();
        }
        machine.frame(video, &mut samples, show);
        for port in 0..2 {
            let (small, large) = machine.rumble(port);
            pads::rumble(port, small, large);
        }
        if let Some(s) = &mut sound
            && !fast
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
        frames += 1;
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

    #[test]
    fn states_come_back_compressed_or_not() {
        let state: Vec<u8> = (0..100_000u32).map(|i| (i >> 5) as u8).collect();
        let small = compress(&state).unwrap();
        assert!(small.len() < state.len() / 4);
        assert_eq!(expand(small.clone()).unwrap(), state);
        assert_eq!(expand(state.clone()).unwrap(), state);
        assert!(expand(small[..small.len() / 2].to_vec()).is_err());
    }
}
