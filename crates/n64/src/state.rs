//! Save states: memory as it is, first and always as long, then the rest.

use crate::ai::Ai;
use crate::bus::{Dp, Pi, Si};
use crate::cart::Cart;
use crate::cpu::Cpu;
use crate::mi::Mi;
use crate::pak::Pak;
use crate::pif::Pif;
use crate::rdp::Rdp;
use crate::rsp::{Rsp, Saved};
use crate::vi::Vi;
use crate::{Error, System};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;

const MAGIC: &[u8; 8] = b"TXN64\0\0\x01";
/// Halfwords of a page of memory, as its ninth bits are kept.
const PAGE: usize = 2048;

#[derive(Serialize, Deserialize)]
struct Rest<'a> {
    cpu: Cow<'a, Cpu>,
    cart: Cow<'a, Cart>,
    sp: Saved,
    dp: Dp,
    mi: Mi,
    vi: Cow<'a, Vi>,
    ai: Cow<'a, Ai>,
    pi: Pi,
    si: Si,
    pif: Cow<'a, Pif>,
    ri: [u32; 8],
    ram_regs: [u32; 16],
    rdp: Cow<'a, Rdp>,
    /// Pages of ninth bits that are not all nothing: which, and four to a
    /// byte.
    hidden: Vec<(u32, Vec<u8>)>,
    waiting: Cow<'a, [u64]>,
    cycle: u32,
}

impl System {
    pub fn save_state(&mut self) -> Vec<u8> {
        self.settle();
        let bus = &self.bus;
        let hidden = bus.rdp.hidden.chunks(PAGE).enumerate();
        let hidden = hidden.filter(|(_, page)| page.iter().any(|b| *b != 0));
        let pack = |page: &[u8]| {
            page.as_chunks::<4>()
                .0
                .iter()
                .map(|b| b[0] | b[1] << 2 | b[2] << 4 | b[3] << 6)
                .collect()
        };
        let rest = Rest {
            cpu: Cow::Borrowed(&self.cpu),
            cart: Cow::Borrowed(&bus.cart),
            sp: bus.sp.save(),
            dp: bus.dp.clone(),
            mi: bus.mi.clone(),
            vi: Cow::Borrowed(&bus.vi),
            ai: Cow::Borrowed(&bus.ai),
            pi: bus.pi.clone(),
            si: bus.si.clone(),
            pif: Cow::Borrowed(&bus.pif),
            ri: bus.ri,
            ram_regs: bus.ram_regs,
            rdp: Cow::Borrowed(&bus.rdp),
            hidden: hidden.map(|(k, page)| (k as u32, pack(page))).collect(),
            waiting: Cow::Borrowed(&bus.waiting),
            cycle: bus.cycle,
        };
        let mut out = Vec::with_capacity(bus.ram.len() + 0x8_0000);
        out.extend(MAGIC);
        out.extend(self.identity().to_le_bytes());
        out.extend((bus.ram.len() as u32).to_le_bytes());
        out.extend(&bus.ram.bytes);
        // (Into memory: it cannot fail.)
        postcard::to_extend(&rest, out).unwrap_or_default()
    }

    pub fn load_state(&mut self, data: &[u8]) -> Result<(), Error> {
        let rest = data.strip_prefix(MAGIC).ok_or(Error::BadState)?;
        let (identity, rest) = rest.split_first_chunk().ok_or(Error::BadState)?;
        let (len, rest) = rest.split_first_chunk().ok_or(Error::BadState)?;
        let len = u32::from_le_bytes(*len) as usize;
        if u32::from_le_bytes(*identity) != self.identity() || !matches!(len, 0x40_0000 | 0x80_0000) {
            return Err(Error::StateMismatch);
        }
        let (ram, rest) = rest.split_at_checked(len).ok_or(Error::BadState)?;
        let (rest, _) = postcard::take_from_bytes::<Rest>(rest).map_err(|_| Error::BadState)?;
        let sp = Rsp::restore(rest.sp).ok_or(Error::BadState)?;
        let (mut pif, mut cart, mut rdp) = (rest.pif.into_owned(), rest.cart.into_owned(), rest.rdp.into_owned());
        let whole = pif.ram.len() == 64
            && cart.is_whole()
            && rdp.tmem.len() == 4096
            && rest.cpu.tlb.is_whole()
            && rest.vi.is_whole()
            && rest.ai.is_whole()
            && pif.ports.iter().all(|p| p.pak.is_whole());
        if !whole {
            return Err(Error::BadState);
        }
        // Game Boy cartridges come without their games: those plugged in
        // now have them.
        cart.written = self.bus.cart.written;
        for (new, old) in pif.ports.iter_mut().zip(&self.bus.pif.ports) {
            if let (Pak::Memory { written, .. }, Pak::Memory { written: still, .. }) = (&mut new.pak, &old.pak) {
                *written = *still;
            }
            if let Pak::Transfer(new) = &mut new.pak {
                let Pak::Transfer(old) = &old.pak else {
                    return Err(Error::StateMismatch);
                };
                new.cart.written = old.cart.written;
                if !new.cart.take_rom(&old.cart) {
                    return Err(Error::StateMismatch);
                }
            }
        }
        let bus = &mut self.bus;
        if bus.ram.len() != len {
            bus.resize(len);
        }
        bus.ram.bytes.copy_from_slice(ram);
        let mut hidden = std::mem::take(&mut bus.rdp.hidden);
        hidden.fill(0);
        for (k, page) in rest.hidden {
            let Some(to) = hidden.chunks_mut(PAGE).nth(k as usize) else {
                continue;
            };
            for (to, b) in to.as_chunks_mut::<4>().0.iter_mut().zip(page) {
                *to = [b & 3, b >> 2 & 3, b >> 4 & 3, b >> 6];
            }
        }
        rdp.hidden = hidden;
        cart.rom = bus.cart.rom.clone();
        let sound = std::mem::take(&mut bus.ai.out);
        self.cpu = rest.cpu.into_owned();
        bus.cart = cart;
        *bus.sp = sp;
        (bus.dp, bus.mi, bus.vi, bus.ai) = (rest.dp, rest.mi, rest.vi.into_owned(), rest.ai.into_owned());
        (bus.pi, bus.si, bus.pif, bus.rdp) = (rest.pi, rest.si, pif, rdp);
        (bus.ri, bus.ram_regs) = (rest.ri, rest.ram_regs);
        (bus.waiting, bus.cycle) = (rest.waiting.into_owned(), rest.cycle);
        bus.ai.out = sound;
        bus.stirred = false;
        self.cpu.remode();
        self.cpu.remap(bus);
        self.hand_over();
        self.all_changed();
        self.look();
        Ok(())
    }
}
