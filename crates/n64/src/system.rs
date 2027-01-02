//! The console as a whole.

use crate::away::{Away, Link};
use crate::bus::Bus;
use crate::cart::{self, Cart, Header, Kept};
use crate::codes::{self, Code};
use crate::cpu::Cpu;
use crate::map::{DRAWN, PAGE, SHARED};
use crate::pak::{PAK_SIZE, Pak};
use crate::pif::{Device, Held, Pif, Port};
use crate::scan::{self, Picture};
use crate::transfer::Transfer;
use crate::{Error, Region};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Options {
    /// Without the Expansion Pak: 4 MB instead of 8.
    pub small: bool,
}

pub struct System {
    pub cpu: Cpu,
    pub bus: Bus,
    header: Header,
    options: Options,
    identity: u32,
    picture: Picture,
    codes: Vec<Code>,
    /// The cheat device's own button.
    pub code_button: bool,
    pub jit: Option<Box<crate::jit::cpu::Jit>>,
}

/// A fifth of a second: about what the start-up code's loops come to, at the
/// speed of code that is not cached.
const MEMORY_SET_UP: u64 = 93_750_000 / 5;

impl System {
    pub fn new(rom: &[u8], options: Options) -> Result<Self, Error> {
        let rom = cart::in_order(rom)?;
        let header = Header::read(&rom);
        let size = if options.small { 0x40_0000 } else { 0x80_0000 };
        let bus = Bus::new(
            size,
            Cart::new(&rom, header.kept, !header.about.known),
            Pif::new(header.cic, header.about.clock),
            header.region,
        );
        let mut system = Self {
            cpu: Cpu::new(),
            bus,
            identity: cart::crc32(&rom[..0x1000.min(rom.len())]) ^ rom.len() as u32,
            header,
            options,
            picture: Picture::default(),
            codes: Vec::new(),
            code_button: false,
            jit: None,
        };
        system.start(false);
        (0..4).for_each(|k| system.set_pak(k, system.usual_pak_of(k)));
        system.bus.pif.ports.iter_mut().for_each(|p| p.swapped = false);
        Ok(system)
    }

    pub fn header(&self) -> &Header {
        &self.header
    }

    /// What the console's own start-up leaves: the cartridge's in the RSP's
    /// memory, told what it is in.
    fn start(&mut self, warm: bool) {
        let bus = &mut self.bus;
        for at in (0x40..0x1000).step_by(4) {
            let v = bus.cart.rom32(at);
            bus.sp.set_word(at as usize, v);
        }
        // What is left of the console's own in the other half, which one
        // kind of start-up reads to go on.
        let left = [
            0x3C0D_BFC0,
            0x8DA8_07FC,
            0x25AD_07C0,
            0x3108_0080,
            0x5500_FFFC,
            0x3C0D_BFC0,
            0x8DA8_0024,
            0x3C0B_B000,
        ];
        for (k, v) in left.into_iter().enumerate() {
            bus.sp.set_word(0x1000 + 4 * k, v);
        }
        // The cartridge's first word is how it is read.
        let first = bus.cart.rom32(0);
        for (r, shift) in [(0x14, 0), (0x18, 8), (0x1C, 16), (0x20, 20)] {
            let v = first >> shift
                & if r == 0x1C {
                    0xF
                } else if r == 0x20 {
                    3
                } else {
                    0xFF
                };
            bus.write::<4>(0x0460_0000 + r, v.into(), 0);
        }
        let size = bus.ram.len() as u32;
        // (Its start-up would find this out; we have it skip that.)
        bus.ram.write32(0x318, size);
        bus.ram.write32(0x3F0, size);
        if self.header.cic == cart::Cic::X105 {
            // An instruction of it, which it leaves there and games look for.
            bus.ram.write32(0x2F_E1C0, 0xAD17_0014);
        }
        let cpu = &mut self.cpu;
        let sext = |v: u32| v as i32 as u64;
        let tv = match self.header.region {
            crate::Region::Pal => 0,
            crate::Region::Ntsc => 1,
            crate::Region::Mpal => 2,
        };
        cpu.gpr[11] = sext(0xA400_0040);
        cpu.gpr[20] = tv;
        cpu.gpr[21] = warm.into();
        cpu.gpr[22] = self.header.cic.seed().into();
        cpu.gpr[29] = sext(0xA400_1FF0);
        cpu.gpr[31] = sext(0xA400_1550);
        cpu.jump(sext(0xA400_0040));
        // It starts the clock, then finds out how to talk to the memory,
        // which takes it a while; ours is ready, but the while must pass: some
        // games are not ready for a start in under half a second (they then
        // wait for the rest before they have set up what waiting takes).
        for _ in 0..16 {
            self.cpu.step(&mut self.bus);
        }
        self.cpu.now += MEMORY_SET_UP;
    }

    /// Runs to the end of the field.
    pub fn run_frame(&mut self) {
        loop {
            let now = self.cpu.now;
            self.cpu.deadline = self.bus.due(now).min(self.cpu.timer);
            match &mut self.jit {
                Some(jit) => jit.run(&mut self.cpu, &mut self.bus),
                None => self.cpu.run(&mut self.bus),
            }
            let ended = self.bus.catch_up(self.cpu.now);
            self.bus.stirred = false;
            self.cpu.take_interrupt(self.bus.mi.pending());
            if ended {
                self.forgive();
                // (Once the game itself asks for the fields: before, the
                // start-up code sums what it loads, and a changed byte of
                // it stops the console.)
                if !self.codes.is_empty() && self.bus.mi.mask & crate::mi::VI != 0 {
                    let bus = &mut self.bus;
                    codes::places(&self.codes).for_each(|at| bus.before_read(at, 2));
                    let mut places = Vec::new();
                    codes::apply(&self.codes, &mut bus.ram, self.code_button, |at, len| {
                        places.push((at, len))
                    });
                    places.into_iter().for_each(|(at, len)| bus.wrote(at, len));
                }
                if let Some(jit) = &mut self.jit {
                    jit.end_field();
                }
                if let Some(jit) = &mut self.bus.sp_jit {
                    jit.end_field();
                }
                self.look();
                return;
            }
        }
    }

    /// The start-up code stops for ever, jumping to itself, at a cartridge
    /// whose sum is not the one in its header. A changed game has this (the
    /// Wii's editions, betas): let it go on, to what comes next.
    fn forgive(&mut self) {
        const FOR_EVER: u32 = 0x0411_FFFF;
        let at = self.cpu.pc as u32;
        if self.bus.mi.mask == 0
            && (0x8000_0100..0x8000_0400).contains(&at)
            && self.bus.ram.read32(at as usize & 0x3FC) == FOR_EVER
        {
            self.cpu.jump(self.cpu.pc.wrapping_add(8));
        }
    }

    /// Makes the picture again from what is there now.
    pub fn look(&mut self) {
        let bus = &mut self.bus;
        if let Some(away) = &mut bus.away {
            away.show(&bus.vi, &bus.ram, &mut bus.map);
            if let Some(picture) = away.picture() {
                self.picture = picture;
            }
            return;
        }
        let (vi, rdp) = (&self.bus.vi, &self.bus.rdp);
        scan::scan(vi, self.header.region, &self.bus.ram, &rdp.hidden, &mut self.picture);
    }

    /// The size of the picture shown, wherever it is drawn.
    pub fn size(&self) -> (usize, usize) {
        match scan::layout(&self.bus.vi, self.header.region) {
            Some(l) if self.bus.away.is_some() => (l.width, l.height),
            _ => (self.picture.width.max(1), self.picture.height.max(1)),
        }
    }

    /// Draws elsewhere from now on; None: here.
    pub fn draw_away(&mut self, link: Option<Box<dyn Link>>) {
        self.settle();
        let pages = self.bus.ram.len() as u32 / PAGE;
        (0..pages).for_each(|page| {
            [SHARED, DRAWN]
                .into_iter()
                .for_each(|f| self.bus.map.flag(page, f, false))
        });
        self.bus.away = link.map(|link| Box::new(Away::new(link, self.header.region)));
        self.hand_over();
        // (The game may be paused.)
        self.look();
    }

    /// What draws elsewhere gets everything as it is now.
    pub(crate) fn hand_over(&mut self) {
        let bus = &mut self.bus;
        if let Some(away) = &mut bus.away {
            away.send_all(&bus.ram, &mut bus.map, &bus.rdp);
        }
    }

    /// What was drawn elsewhere is here too: before a state is saved.
    pub fn settle(&mut self) {
        let bus = &mut self.bus;
        if let Some(away) = &mut bus.away {
            away.bring_all(&mut bus.ram, &mut bus.map, &mut bus.rdp);
        }
    }

    /// What draws elsewhere does not answer: the game cannot go on.
    pub fn is_lost(&self) -> bool {
        self.bus.away.as_ref().is_some_and(|a| a.lost)
    }

    /// All of memory may have changed.
    pub(crate) fn all_changed(&mut self) {
        match &mut self.jit {
            Some(jit) => jit.look_again(&mut self.bus),
            None => self.bus.code_written.clear(),
        }
    }

    /// Compiles code from now on. The console must be on the heap, where
    /// compiled code finds it.
    pub fn set_compiler(&mut self, cpu: Box<dyn crate::jit::Backend>, rsp: Box<dyn crate::jit::Backend>) {
        self.jit = Some(Box::new(crate::jit::cpu::Jit::new(cpu)));
        self.bus.sp_jit = Some(Box::new(crate::jit::rsp::Jit::new(rsp)));
    }

    /// What the compilers did: the processor's and the RSP's.
    pub fn compiled(&self) -> Option<[crate::jit::Stats; 2]> {
        Some([self.jit.as_ref()?.stats, self.bus.sp_jit.as_ref()?.stats])
    }

    /// Of this game: states go by it.
    pub(crate) fn identity(&self) -> u32 {
        self.identity
    }

    pub fn region(&self) -> Region {
        self.header.region
    }

    /// As its button does.
    pub fn reset(&mut self) {
        self.settle();
        let size = self.bus.ram.len();
        let ram = std::mem::replace(&mut self.bus.ram, crate::ram::Ram::new(size));
        let cart = self.bus.cart.clone();
        let mut pif = Pif::new(self.header.cic, self.header.about.clock);
        pif.clock = self.bus.pif.clock;
        pif.ports = self.bus.pif.ports.clone();
        let sound = std::mem::take(&mut self.bus.ai.out);
        let (jit, away) = (self.bus.sp_jit.take(), self.bus.away.take());
        self.bus = Bus::new(size, cart, pif, self.header.region);
        (self.bus.ram, self.bus.ai.out, self.bus.sp_jit) = (ram, sound, jit);
        self.cpu = Cpu::new();
        self.cpu.remap(&mut self.bus);
        self.start(true);
        self.bus.away = away;
        self.hand_over();
        self.all_changed();
    }

    // What is kept: the cartridge's, then the Controller Paks' of the
    // controllers up to the last that has one written to.

    fn paks(&self) -> usize {
        let used = |p: &Port| p.kept.is_some() || matches!(p.pak, Pak::Memory { used: true, .. });
        self.bus.pif.ports.iter().rposition(used).map_or(0, |k| k + 1)
    }

    pub fn has_battery(&self) -> bool {
        self.bus.cart.kept != Kept::None || self.paks() > 0 || self.header.about.pak || self.bus.cart.unknown
    }

    pub fn battery(&self) -> Vec<u8> {
        let mut out = self.bus.cart.saved.to_vec();
        for port in &self.bus.pif.ports[..self.paks()] {
            match (&port.pak, &port.kept) {
                (Pak::Memory { data, .. }, _) | (_, Some(data)) => out.extend(data),
                _ => out.extend(crate::pak::formatted()),
            }
        }
        out
    }

    pub fn is_battery_size(&self, len: usize) -> bool {
        let cart = self.bus.cart.saved.len();
        let sizes = [Kept::Eeprom4k, Kept::Eeprom16k, Kept::Sram, Kept::Flash].map(Kept::size);
        len > 0 && len >= cart && (len - cart).is_multiple_of(PAK_SIZE) && len <= cart + 4 * PAK_SIZE
            || self.bus.cart.unknown && sizes.contains(&len)
            // (Some emulators keep the small EEPROM in a file of the large one's size.)
            || cart == Kept::Eeprom4k.size() && len == Kept::Eeprom16k.size()
    }

    pub fn set_battery(&mut self, data: &[u8]) -> Result<(), Error> {
        if !self.is_battery_size(data.len()) {
            return Err(Error::BadSave);
        }
        let cart = &mut self.bus.cart;
        if cart.unknown && cart.kept == Kept::None {
            let kinds = [Kept::Eeprom4k, Kept::Eeprom16k, Kept::Sram, Kept::Flash];
            if let Some(kept) = kinds.into_iter().find(|k| k.size() == data.len()) {
                cart.kept = kept;
                cart.saved = data.into();
                return Ok(());
            }
        }
        let data = if cart.kept == Kept::Eeprom4k && data.len() == Kept::Eeprom16k.size() {
            &data[..Kept::Eeprom4k.size()]
        } else {
            data
        };
        let (own, paks) = data.split_at(cart.saved.len());
        cart.saved.copy_from_slice(own);
        for (port, data) in self.bus.pif.ports.iter_mut().zip(paks.chunks(PAK_SIZE)) {
            if matches!(port.pak, Pak::Memory { .. }) {
                port.pak = Pak::Memory {
                    data: data.into(),
                    written: false,
                    used: true,
                };
            } else {
                port.kept = Some(data.into());
            }
        }
        Ok(())
    }

    pub fn take_battery_written(&mut self) -> bool {
        let mut written = std::mem::take(&mut self.bus.cart.written);
        for port in &mut self.bus.pif.ports {
            if let Pak::Memory { written: w, used, .. } = &mut port.pak {
                *used |= *w;
                written |= std::mem::take(w);
            }
        }
        written
    }

    // What is plugged in.

    /// The pak a game is best played with.
    pub fn usual_pak(&self) -> &'static str {
        let about = self.header.about;
        match () {
            () if self.header.kept != Kept::None && about.rumble => "rumble",
            () if about.pak || !about.known => "memory",
            () if about.rumble => "rumble",
            () => "memory",
        }
    }

    /// What a controller starts with. Only the first has a Controller Pak:
    /// some games ask each player who has one about it, and wait for that
    /// controller's answer (South Park Rally).
    pub fn usual_pak_of(&self, port: usize) -> &'static str {
        match self.usual_pak() {
            "memory" if port > 0 => "none",
            pak => pak,
        }
    }

    pub fn set_pak(&mut self, port: usize, name: &str) {
        let Some(port) = self.bus.pif.ports.get_mut(port) else {
            return;
        };
        let now = match &port.pak {
            Pak::None => "none",
            Pak::Memory { .. } => "memory",
            Pak::Rumble { .. } => "rumble",
            Pak::Transfer(_) => "transfer",
        };
        if now == name {
            return;
        }
        if let Pak::Memory { data, used: true, .. } = &port.pak {
            port.kept = Some(data.clone());
        }
        port.pak = match name {
            "memory" => match port.kept.take() {
                Some(data) => Pak::Memory {
                    data,
                    written: false,
                    used: true,
                },
                None => Pak::memory(),
            },
            "rumble" => Pak::Rumble { on: false },
            _ => Pak::None,
        };
        port.swapped = true;
    }

    /// A Transfer Pak with a Game Boy's cartridge.
    pub fn plug_game_boy(&mut self, port: usize, rom: &[u8]) -> Result<(), Error> {
        let transfer = Transfer::new(rom)?;
        self.set_pak(port, "none");
        if let Some(port) = self.bus.pif.ports.get_mut(port) {
            port.pak = Pak::Transfer(Box::new(transfer));
            port.swapped = true;
        }
        Ok(())
    }

    /// Each Transfer Pak from a controller of `from` to the one at the same
    /// place in `to`.
    pub fn move_game_boys(&mut self, from: &[usize], to: &[usize]) {
        if from == to {
            return;
        }
        let paks: Vec<Pak> = from
            .iter()
            .map(|&port| {
                let pak = std::mem::take(&mut self.bus.pif.ports[port].pak);
                self.set_pak(port, self.usual_pak_of(port));
                pak
            })
            .collect();
        for (pak, &port) in paks.into_iter().zip(to) {
            self.set_pak(port, "none");
            self.bus.pif.ports[port].pak = pak;
            self.bus.pif.ports[port].swapped = true;
        }
    }

    pub fn game_boy(&self, port: usize) -> Option<&Transfer> {
        match &self.bus.pif.ports.get(port)?.pak {
            Pak::Transfer(t) => Some(t),
            _ => None,
        }
    }

    pub fn game_boy_mut(&mut self, port: usize) -> Option<&mut Transfer> {
        match &mut self.bus.pif.ports.get_mut(port)?.pak {
            Pak::Transfer(t) => Some(t),
            _ => None,
        }
    }

    pub fn rumble(&self, port: usize) -> bool {
        matches!(self.bus.pif.ports.get(port), Some(p) if matches!(p.pak, Pak::Rumble { on: true }))
    }

    /// Right and up, in the mouse's own steps.
    pub fn move_mouse(&mut self, port: usize, right: i32, up: i32) {
        if let Some(port) = self.bus.pif.ports.get_mut(port) {
            port.moved[0] = port.moved[0].saturating_add(right);
            port.moved[1] = port.moved[1].saturating_add(up);
        }
    }

    pub fn has_clock(&self) -> bool {
        self.bus.pif.has_clock
    }

    /// Seconds since 1970, where the player is.
    pub fn clock(&self) -> i64 {
        self.bus.pif.clock
    }

    pub fn set_clock(&mut self, seconds: i64) {
        self.bus.pif.clock = seconds;
    }

    pub fn set_codes(&mut self, codes: Vec<Code>) {
        self.codes = codes;
    }

    pub fn picture(&self) -> &Picture {
        &self.picture
    }

    /// Fields a second.
    pub fn rate(&self) -> f64 {
        self.bus.vi.rate()
    }

    pub fn take_audio(&mut self) -> Vec<i16> {
        std::mem::take(&mut self.bus.ai.out.out)
    }

    pub fn set_held(&mut self, port: usize, held: Held) {
        self.bus.pif.ports[port].held = held;
    }

    pub fn set_device(&mut self, port: usize, device: Device) {
        self.bus.pif.ports[port].device = device;
    }

    pub fn options(&self) -> Options {
        self.options
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A game that adds to a counter in memory for ever, from its first
    /// instruction.
    pub fn rom(code: [u8; 4]) -> Vec<u8> {
        let mut rom = vec![0; 0x10_0000];
        rom[..4].copy_from_slice(&0x8037_1240_u32.to_be_bytes());
        rom[0x3B..0x3F].copy_from_slice(&code);
        // lui t0, 0xA010; loop: lw t1, 0(t0); addiu t1, 1; b loop; sw t1
        let program: [u32; 5] = [0x3C08_A010, 0x8D09_0000, 0x2529_0001, 0x1000_FFFD, 0xAD09_0000];
        for (to, v) in rom[0x40..].chunks_mut(4).zip(program) {
            to.copy_from_slice(&v.to_be_bytes());
        }
        rom
    }

    fn system() -> System {
        System::new(&rom(*b"NSME"), Options::default()).unwrap()
    }

    #[test]
    fn pages_past_the_end_are_refused() {
        let (mut a, mut b) = (system(), system());
        let entry = crate::cpu::tlb::Entry {
            mask: 0xFFFF_FFFF,
            hi: 0xFFFF_FFFF_FFFF_E000,
            lo: [7, 7],
        };
        a.cpu.tlb.entries[0] = entry;
        assert!(b.load_state(&a.save_state()).is_err());
        // A mask with gaps, which a game may write: nothing out of place.
        a.cpu.tlb.entries[0].mask = 0x0180_0000;
        assert!(b.load_state(&a.save_state()).is_ok());
    }

    #[test]
    fn states_go_on_alike() {
        let (mut a, mut b) = (system(), system());
        // (The first dozen go by while the memory is set up.)
        (0..15).for_each(|_| a.run_frame());
        assert!(a.bus.ram.read32(0x10_0000) > 1000);
        let state = a.save_state();
        b.load_state(&state).unwrap();
        assert!(b.save_state() == state);
        for s in [&mut a, &mut b] {
            (0..3).for_each(|_| s.run_frame());
        }
        assert!(a.save_state() == b.save_state());
        // Of another game, damaged, or with half the memory.
        let mut other = System::new(&rom(*b"NZLE"), Options::default()).unwrap();
        assert_eq!(other.load_state(&state), Err(Error::StateMismatch));
        for len in [0, 7, 20, 0x10_0000, state.len() - 9] {
            assert_eq!(a.load_state(&state[..len]), Err(Error::BadState));
        }
        let mut small = System::new(&rom(*b"NSME"), Options { small: true }).unwrap();
        small.run_frame();
        a.load_state(&small.save_state()).unwrap();
        assert_eq!(a.save_state().len(), small.save_state().len());
    }

    #[test]
    fn saves_and_paks() {
        // (Super Mario 64 has an EEPROM and no Controller Pak.)
        let mut s = system();
        assert_eq!(s.battery().len(), 512);
        assert!(s.is_battery_size(512) && s.is_battery_size(512 + PAK_SIZE) && !s.is_battery_size(100));
        let save: Vec<u8> = (0..512 + 2 * PAK_SIZE).map(|n| (n / 7) as u8).collect();
        s.set_battery(&save).unwrap();
        assert!(s.battery() == save);
        // Shaking for everyone; else one Controller Pak.
        assert_eq!([0, 1, 2, 3].map(|k| s.usual_pak_of(k)), ["rumble"; 4]);
        s.header.about.rumble = false;
        assert_eq!(
            [0, 1, 2, 3].map(|k| s.usual_pak_of(k)),
            ["memory", "none", "none", "none"]
        );
        // Kept while another pak is plugged in, and back after.
        s.set_pak(1, "rumble");
        assert!(s.battery() == save && !s.rumble(1));
        s.set_pak(1, "memory");
        s.reset();
        assert!(s.battery() == save);
        let state = s.save_state();
        s.set_battery(&save[..512]).unwrap();
        s.load_state(&state).unwrap();
        assert!(s.battery() == save);
    }

    #[test]
    fn the_upper_segments_are_mapped_too() {
        // (Gauntlet Legends runs from there: interpreted, it was too slow.)
        let mut s = system();
        let virt = 0xFFFF_FFFF_E000_2000;
        s.cpu.cp0[crate::cpu::cp0::ENTRY_HI] = virt & 0xC000_00FF_FFFF_FFFF;
        // (Pages 64 and 65, there for all, writable.)
        s.cpu.cp0[crate::cpu::cp0::ENTRY_LO0] = 0x40 << 6 | 7;
        s.cpu.cp0[crate::cpu::cp0::ENTRY_LO1] = 0x41 << 6 | 7;
        s.cpu.write_tlb(&mut s.bus, 0);
        assert_eq!(s.bus.map.plain_read(virt + 0x1234), Some(0x4_1234));
        assert_eq!(s.bus.map.plain_write(virt + 4), Some(0x4_0004));
    }

    #[test]
    fn an_rsp_seen_to_have_ended_interrupts_at_once() {
        // (Ogre Battle 64 looks until it has, then starts it again: an
        // interrupt that came later told of the wrong task.)
        let mut s = system();
        let bus = &mut s.bus;
        bus.write::<4>(0x0400_1000, 0x0000_000D, 1000);
        // Let it interrupt when it ends, and go.
        bus.write::<4>(0x0404_0010, 0x101, 1000);
        bus.stirred = false;
        assert_eq!(bus.read32(0x0404_0010, 2000) & 3, 3);
        assert!(bus.stirred && bus.mi.raised & crate::mi::SP != 0);
    }

    #[test]
    fn a_changed_cartridge_starts() {
        let mut s = system();
        // What the start-up code ends in when the sum is wrong, and the way
        // on after it.
        s.bus.ram.write32(0x1C8, 0x0411_FFFF);
        s.bus.ram.write32(0x1D0, 0x0411_FFFF);
        s.cpu.jump(0xFFFF_FFFF_8000_01C8);
        s.run_frame();
        assert_eq!(s.cpu.pc as u32, 0x8000_01D0);
    }
}
