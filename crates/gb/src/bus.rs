//! What the processor sees: memory, the registers, and the time each access
//! takes, during which everything else goes on.

use serde::{Deserialize, Serialize};

use crate::apu::Apu;
use crate::cart::Cart;
use crate::ppu::Ppu;
use crate::sgb::Sgb;
use crate::timer::{Serial, Timer};

pub mod button {
    pub const RIGHT: u8 = 0x01;
    pub const LEFT: u8 = 0x02;
    pub const UP: u8 = 0x04;
    pub const DOWN: u8 = 0x08;
    pub const A: u8 = 0x10;
    pub const B: u8 = 0x20;
    pub const SELECT: u8 = 0x40;
    pub const START: u8 = 0x80;
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Joypad {
    /// As `button`.
    pressed: u8,
    select: u8,
}

impl Joypad {
    fn lines(&self) -> u8 {
        let mut low = 0;
        if self.select & 0x10 == 0 {
            low |= self.pressed & 0xF;
        }
        if self.select & 0x20 == 0 {
            low |= self.pressed >> 4;
        }
        !low & 0xF
    }

    pub fn any_selected(&self) -> bool {
        self.lines() != 0xF
    }

    fn read(&self, id: u8) -> u8 {
        0xC0 | self.select | if self.select == 0x30 { id } else { self.lines() }
    }
}

/// The Game Boy Color's copies into video memory.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Hdma {
    from: u16,
    to: u16,
    /// Blocks of 16 bytes left, less one.
    left: u8,
    /// A block a line, as each is drawn; otherwise all at once.
    by_line: bool,
    active: bool,
}

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
struct OamDma {
    from: u16,
    /// The next byte; 160: done.
    next: u8,
    /// Cycles before it starts.
    wait: u8,
    /// The sprites' memory is taken (also as one starts over another).
    busy: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Bus {
    cgb: bool,
    pub ppu: Ppu,
    pub apu: Apu,
    pub timer: Timer,
    pub serial: Serial,
    pub joypad: Joypad,
    pub cart: Cart,
    wram: Vec<u8>,
    hram: Vec<u8>,
    svbk: u8,
    pub if_: u8,
    ie: u8,
    dma: OamDma,
    dma_reg: u8,
    hdma: Hdma,
    /// The processor at twice its speed, and asked to change.
    pub double: bool,
    prepare: bool,
    /// Registers without a use known: FF72 to FF75.
    spare: [u8; 4],
    infrared: u8,
    /// The other console's light is seen.
    #[serde(skip)]
    pub lit: bool,
    #[serde(skip)]
    pub sgb: Option<Box<Sgb>>,
    /// The buttons of a Super Game Boy's four controllers.
    #[serde(skip)]
    pub pads: [u8; 4],
    /// The console's own start, read before the cartridge until it leaves.
    #[serde(skip)]
    pub boot: Vec<u8>,
    pub booting: bool,
    /// The colours' mode, chosen during the start.
    key0: u8,
    /// Clocks (at the first speed) since the frame's start.
    pub clocks: u32,
}

impl Bus {
    pub fn new(cgb: bool, cart: Cart) -> Self {
        Self {
            cgb,
            ppu: Ppu::new(cgb),
            apu: Apu::new(cgb),
            timer: Timer::default(),
            serial: Serial::default(),
            joypad: Joypad {
                pressed: 0,
                select: if cgb { 0x30 } else { 0 },
            },
            cart,
            wram: vec![0; 0x8000],
            hram: vec![0; 0x7F],
            svbk: 0,
            if_: 0,
            ie: 0,
            dma: OamDma {
                next: 160,
                ..OamDma::default()
            },
            dma_reg: if cgb { 0 } else { 0xFF },
            hdma: Hdma {
                left: 0x7F,
                ..Hdma::default()
            },
            double: false,
            prepare: false,
            spare: [0; 4],
            infrared: 0,
            lit: false,
            sgb: None,
            pads: [0; 4],
            boot: Vec::new(),
            booting: false,
            key0: 0,
            clocks: 0,
        }
    }

    pub fn is_whole(&self) -> bool {
        self.wram.len() == 0x8000 && self.hram.len() == 0x7F && self.dma.next <= 160 && self.ppu.is_whole()
    }

    /// The first Game Boy's ways, on a Game Boy Color.
    pub fn set_plain(&mut self) {
        self.key0 = 4;
        self.ppu.colour = false;
        self.ppu.by_place = true;
    }

    pub fn interrupts(&self) -> u8 {
        self.if_ & self.ie & 0x1F
    }

    pub fn acknowledge(&mut self, which: u8) {
        self.if_ &= !(1 << which);
    }

    /// Its infrared port, or the cartridge's, gives light.
    pub fn light(&self) -> bool {
        self.infrared & 1 != 0 || self.cart.light[0]
    }

    pub fn see_light(&mut self, on: bool) {
        self.lit = on;
        self.cart.light[1] = on;
    }

    /// A cheat's: written without any time going by.
    pub fn poke(&mut self, bank: Option<u8>, at: u16, v: u8) {
        match at {
            0xA000..=0xBFFF => {
                let bank = usize::from(bank.unwrap_or(0));
                if let Some(to) = self.cart.ram.get_mut(bank << 13 | usize::from(at & 0x1FFF)) {
                    *to = v;
                }
            }
            0xC000..=0xDFFF => {
                let i = match bank {
                    Some(b) if at >= 0xD000 => usize::from((b & 7).max(1)) << 12 | usize::from(at & 0xFFF),
                    _ => self.wram_at(at),
                };
                self.wram[i] = v;
            }
            0xFF80..=0xFFFE => self.hram[usize::from(at - 0xFF80)] = v,
            _ => {}
        }
    }

    pub fn press_pads(&mut self, pads: [u8; 4]) {
        self.pads = pads;
        let player = self.sgb.as_ref().map_or(0, |s| s.player);
        self.press(pads[usize::from(player & 3)]);
    }

    pub fn press(&mut self, buttons: u8) {
        let before = self.joypad.lines();
        self.joypad.pressed = buttons;
        if before & !self.joypad.lines() != 0 {
            self.if_ |= 0x10;
        }
    }

    /// A machine cycle.
    pub fn idle(&mut self) {
        self.idle_but(0);
    }

    /// A cycle, `but` for its last dots.
    fn idle_but(&mut self, but: u32) {
        let before = self.timer.div;
        if self.timer.cycle() {
            self.if_ |= 4;
        }
        self.divided(before);
        self.dma_step();
        self.others(if self.double { 2 } else { 4 } - but);
    }

    /// What the divider's bits drive, after it changed.
    fn divided(&mut self, before: u16) {
        let after = self.timer.div;
        let falls = before & !after;
        if falls == 0 {
            return;
        }
        if falls >> if self.double { 13 } else { 12 } & 1 != 0 {
            self.apu.divider();
        }
        if self.serial.clock(before, after, self.ppu.colour) {
            self.if_ |= 8;
        }
    }

    /// The parts with a clock of their own, whatever the processor's.
    fn others(&mut self, clocks: u32) {
        self.if_ |= self.ppu.pass(clocks);
        self.apu.pass(clocks);
        self.cart.pass(clocks);
        self.clocks += clocks;
    }

    /// STOP: only the clock goes on (the screen shows nothing).
    pub fn stopped(&mut self) {
        self.apu.pass(4);
        self.clocks += 4;
    }

    /// STOP on a Game Boy Color asked to change its speed.
    pub fn switch_speed(&mut self) -> bool {
        self.write_io(0x04, 0);
        if !self.prepare {
            return false;
        }
        self.prepare = false;
        self.double = !self.double;
        for _ in 0..2050 {
            self.others(if self.double { 2 } else { 4 });
        }
        true
    }

    fn dma_step(&mut self) {
        if self.dma.wait > 0 {
            self.dma.wait -= 1;
            if self.dma.wait == 0 {
                self.dma.next = 0;
            }
        }
        if self.dma.next < 160 {
            self.dma.busy = true;
            let at = self.dma.from.wrapping_add(u16::from(self.dma.next));
            // (Beyond the RAM, its echo.)
            let at = if at >= 0xE000 { at - 0x2000 } else { at };
            self.ppu.oam[usize::from(self.dma.next)] = match at {
                0x8000..=0x9FFF => self.ppu.vram[usize::from(self.ppu.vbk) << 13 | usize::from(at & 0x1FFF)],
                _ => self.look(at),
            };
            self.dma.next += 1;
        } else {
            self.dma.busy = false;
        }
    }

    /// The Game Boy Color's copies, which stop the processor.
    pub fn block_transfers(&mut self, halted: bool) {
        let line = std::mem::take(&mut self.ppu.hblank);
        if !self.hdma.active {
            return;
        }
        if self.hdma.by_line {
            if line && !halted {
                self.idle();
                self.block();
            }
            return;
        }
        self.idle();
        while self.hdma.active {
            self.block();
        }
    }

    fn block(&mut self) {
        for _ in 0..8 {
            for _ in 0..2 {
                let v = match self.hdma.from {
                    0x8000..=0x9FFF | 0xE000.. => 0xFF,
                    at => self.look(at),
                };
                self.ppu.write_vram(self.hdma.to, v);
                self.hdma.from = self.hdma.from.wrapping_add(1);
                self.hdma.to = self.hdma.to.wrapping_add(1);
            }
            self.idle();
            if self.double {
                self.idle();
            }
        }
        if self.hdma.left == 0 || self.hdma.to & 0x1FFF == 0 {
            self.hdma.active = false;
            self.hdma.left = 0x7F;
        } else {
            self.hdma.left -= 1;
        }
    }

    pub fn read(&mut self, at: u16) -> u8 {
        self.idle();
        match at {
            0xFE00..=0xFE9F if self.dma.busy => 0xFF,
            0xFF00..=0xFF7F => self.read_io(at as u8),
            _ => self.look(at),
        }
    }

    /// Memory (not the registers) as it is, without any time going by.
    pub fn look(&self, at: u16) -> u8 {
        match at {
            0x0000..=0x7FFF => {
                if self.booting
                    && !(0x100..0x200).contains(&at)
                    && let Some(v) = self.boot.get(usize::from(at))
                {
                    return *v;
                }
                self.cart.read_rom(at)
            }
            0x8000..=0x9FFF => self.ppu.read_vram(at),
            0xA000..=0xBFFF => self.cart.read_ram(at),
            0xC000..=0xFDFF => self.wram[self.wram_at(at)],
            0xFE00..=0xFE9F => self.ppu.read_oam(at),
            0xFEA0..=0xFEFF => {
                if self.cgb {
                    (at as u8 & 0xF0) | (at as u8 >> 4)
                } else {
                    0
                }
            }
            0xFF80..=0xFFFE => self.hram[usize::from(at - 0xFF80)],
            0xFFFF => self.ie,
            _ => 0xFF,
        }
    }

    fn wram_at(&self, at: u16) -> usize {
        let low = usize::from(at & 0xFFF);
        if at & 0x1000 == 0 {
            return low;
        }
        let bank = if self.ppu.colour { self.svbk & 7 } else { 1 };
        usize::from(bank.max(1)) << 12 | low
    }

    pub fn write(&mut self, at: u16, v: u8) {
        if let 0xFF47..=0xFF49 = at
            && !self.cgb
        {
            // The first consoles show both palettes mixed, for a dot.
            self.idle_but(1);
            let old = self.ppu.read(at as u8);
            self.ppu.write(at as u8, old | v);
            self.others(1);
            self.ppu.write(at as u8, v);
            return;
        }
        self.idle();
        match at {
            0x0000..=0x7FFF => self.cart.write_rom(at, v),
            0x8000..=0x9FFF => self.ppu.write_vram(at, v),
            0xA000..=0xBFFF => self.cart.write_ram(at, v),
            0xC000..=0xFDFF => {
                let i = self.wram_at(at);
                self.wram[i] = v;
            }
            0xFE00..=0xFE9F => {
                if !self.dma.busy {
                    self.ppu.write_oam(at, v);
                }
            }
            0xFEA0..=0xFEFF => {}
            0xFF00..=0xFF7F => self.write_io(at as u8, v),
            0xFF80..=0xFFFE => self.hram[usize::from(at - 0xFF80)] = v,
            0xFFFF => self.ie = v,
        }
    }

    fn read_io(&mut self, reg: u8) -> u8 {
        let colour = self.ppu.colour;
        match reg {
            0x00 => self.joypad.read(self.sgb.as_ref().map_or(15, |s| s.id())),
            0x01 | 0x02 => self.serial.read(reg.into(), colour),
            0x04..=0x07 => self.timer.read(reg.into()),
            0x0F => self.if_ | 0xE0,
            0x10..=0x3F => self.apu.read(reg),
            0x46 => self.dma_reg,
            0x40..=0x4B => self.ppu.read(reg),
            0x4D if colour => 0x7E | u8::from(self.double) << 7 | u8::from(self.prepare),
            0x4F if self.cgb => self.ppu.read(reg),
            0x55 if colour => self.hdma.left & 0x7F | u8::from(!self.hdma.active) << 7,
            0x56 if colour => {
                self.infrared
                    | if self.lit && self.infrared & 0xC0 == 0xC0 {
                        0x3C
                    } else {
                        0x3E
                    }
            }
            0x68 | 0x6A if self.cgb => self.ppu.read(reg),
            0x69 | 0x6B if colour => self.ppu.read(reg),
            0x6C if self.cgb => u8::from(self.ppu.by_place) | 0xFE,
            0x70 if colour => self.svbk | 0xF8,
            0x72 | 0x73 if self.cgb => self.spare[usize::from(reg - 0x72)],
            0x74 if colour => self.spare[2],
            0x75 if self.cgb => self.spare[3] | 0x8F,
            0x76 | 0x77 if self.cgb => self.apu.digital(reg == 0x77),
            _ => 0xFF,
        }
    }

    fn write_io(&mut self, reg: u8, v: u8) {
        let colour = self.ppu.colour;
        match reg {
            0x00 => {
                let before = self.joypad.lines();
                if let Some(s) = &mut self.sgb {
                    s.lines(self.joypad.select, v & 0x30);
                    self.joypad.pressed = self.pads[usize::from(s.player & 3)];
                }
                self.joypad.select = v & 0x30;
                if before & !self.joypad.lines() != 0 {
                    self.if_ |= 0x10;
                }
            }
            0x01 | 0x02 => self.serial.write(reg.into(), v),
            0x04 => {
                let before = self.timer.div;
                self.timer.write(4, 0);
                self.divided(before);
            }
            0x05..=0x07 => {
                if self.timer.write(reg.into(), v) {
                    self.if_ |= 4;
                }
            }
            0x0F => self.if_ = v & 0x1F,
            0x10..=0x3F => self.apu.write(reg, v),
            0x46 => {
                self.dma_reg = v;
                self.dma.from = u16::from(v) << 8;
                self.dma.wait = 2;
            }
            0x40..=0x4B => self.if_ |= self.ppu.write(reg, v),
            0x4C if self.booting => self.key0 = v,
            0x4D if colour => self.prepare = v & 1 != 0,
            0x4F if colour => _ = self.ppu.write(reg, v),
            0x50 if v & 1 != 0 && self.booting => {
                self.booting = false;
                if self.cgb && self.key0 & 4 != 0 {
                    self.set_plain();
                }
            }
            0x51 if colour => self.hdma.from = self.hdma.from & 0xFF | u16::from(v) << 8,
            0x52 if colour => self.hdma.from = self.hdma.from & 0xFF00 | u16::from(v & 0xF0),
            0x53 if colour => self.hdma.to = self.hdma.to & 0xFF | u16::from(v & 0x1F) << 8 | 0x8000,
            0x54 if colour => self.hdma.to = self.hdma.to & 0xFF00 | u16::from(v & 0xF0),
            0x55 if colour => self.start_hdma(v),
            0x56 if colour => self.infrared = v & 0xC1,
            0x68..=0x6B if colour => _ = self.ppu.write(reg, v),
            0x6C if self.booting => self.ppu.by_place = v & 1 != 0,
            0x70 if colour => self.svbk = v & 7,
            0x72 | 0x73 if self.cgb => self.spare[usize::from(reg - 0x72)] = v,
            0x74 if colour => self.spare[2] = v,
            0x75 if self.cgb => self.spare[3] = v & 0x70,
            _ => {}
        }
    }

    fn start_hdma(&mut self, v: u8) {
        if self.hdma.active && self.hdma.by_line && v & 0x80 == 0 {
            // Called off.
            self.hdma.active = false;
            self.hdma.left = v & 0x7F;
            return;
        }
        self.hdma.left = v & 0x7F;
        self.hdma.by_line = v & 0x80 != 0;
        self.hdma.active = true;
        // Between two lines (or without a picture), the first goes at once.
        self.ppu.hblank = self.hdma.by_line && (!self.ppu.is_on() || self.ppu.read(0x41) & 3 == 0);
    }
}
