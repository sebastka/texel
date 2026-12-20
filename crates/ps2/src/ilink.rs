//! The i.LINK (IEEE 1394) controller at 0x1F808400, with nothing plugged
//! in: as much of its link layer as drivers wait for when they start, from
//! PCSX2's model (`FW.cpp`, D176). Its registers are kept with the IOP's
//! other registers (`IopBus::regs`, saved with the machine); its PHY's 16
//! registers too, under keys no physical address takes (`PHY`).

use std::collections::BTreeMap;

use crate::iop::{Intc, irq};

pub const BASE: u32 = 0x1F80_8400;
pub const END: u32 = 0x1F80_8500;

/// Node ID: bus 0x3FF (the local bus), node 0, valid.
const NODE_ID: u32 = 0x00;
/// Control register 0: bit 23 (bus ID reset) clears itself.
const CTRL0: u32 = 0x08;
/// Control register 2: bit 3 says the link's clock runs (SCLK OK).
const CTRL2: u32 = 0x10;
/// PHY access: bit 31 reads, bit 30 writes a PHY register (number in bits
/// 8 to 11, data in 0 to 7); a read's answer comes in bits 0 to 15, the
/// register's number in bits 8 to 11, with its interrupt.
const PHY_ACCESS: u32 = 0x14;
/// Interrupt status (written 1 to clear) and mask, three pairs.
const INTR0: u32 = 0x20;
const INTR0_MASK: u32 = 0x24;
const INTR_STATUS: [u32; 3] = [0x20, 0x28, 0x30];
/// The PHY's answer to a read (`INTR0`'s bit 30, RRx).
const RRX: u32 = 1 << 30;
/// The link's version.
const VERSION: u32 = 0x7C;

/// Where the PHY's registers are kept in `IopBus::regs`.
const PHY: u32 = 0xFFFF_FF00;

pub fn read(regs: &BTreeMap<u32, u32>, pa: u32) -> u32 {
    match pa - BASE {
        NODE_ID => 0xFFC0_0001,
        VERSION => 0x1000_0001,
        _ => regs.get(&pa).copied().unwrap_or(0),
    }
}

pub fn write(regs: &mut BTreeMap<u32, u32>, pa: u32, v: u32, intc: &mut Intc) {
    match pa - BASE {
        CTRL0 => {
            regs.insert(pa, v & !(1 << 23));
        }
        CTRL2 => {
            regs.insert(pa, 0x8);
        }
        PHY_ACCESS if v & 1 << 30 != 0 => {
            regs.insert(PHY + (v >> 8 & 0xF), v & 0xFF);
            regs.insert(pa, v & !(1 << 30 | 0xFFFF));
        }
        PHY_ACCESS if v & 1 << 31 != 0 => {
            let reg = v >> 24 & 0xF;
            let data = regs.get(&(PHY + reg)).copied().unwrap_or(0);
            regs.insert(pa, (v & !(1 << 31)) | reg << 8 | data);
            if regs.get(&(BASE + INTR0_MASK)).copied().unwrap_or(0) & RRX != 0 {
                *regs.entry(BASE + INTR0).or_insert(0) |= RRX;
                intc.raise(irq::ILINK);
            }
        }
        off if INTR_STATUS.contains(&off) => {
            let stat = regs.entry(pa).or_insert(0);
            *stat &= !v;
        }
        _ => {
            regs.insert(pa, v);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A driver starting the link (Gran Turismo 3's PDI1394.IRX): it writes
    /// control register 2 and waits for the link's clock.
    #[test]
    fn the_link_clock_runs_once_written() {
        let mut regs = BTreeMap::new();
        let mut intc = Intc::default();
        assert_eq!(read(&regs, BASE + CTRL2), 0);
        write(&mut regs, BASE + CTRL2, 2, &mut intc);
        assert_eq!(read(&regs, BASE + CTRL2) & 8, 8);
    }

    /// A PHY register written, then read back with its interrupt.
    #[test]
    fn phy_registers_answer_reads() {
        let mut regs = BTreeMap::new();
        let mut intc = Intc::default();
        write(&mut regs, BASE + INTR0_MASK, RRX, &mut intc);
        write(&mut regs, BASE + PHY_ACCESS, 1 << 30 | 4 << 8 | 0x5A, &mut intc);
        assert_eq!(intc.stat, 0);
        write(&mut regs, BASE + PHY_ACCESS, 1 << 31 | 4 << 24, &mut intc);
        assert_eq!(read(&regs, BASE + PHY_ACCESS) & 0xFFFF, 0x045A);
        assert_eq!(read(&regs, BASE + INTR0), RRX);
        assert_eq!(intc.stat, 1 << irq::ILINK);
        write(&mut regs, BASE + INTR0, RRX, &mut intc);
        assert_eq!(read(&regs, BASE + INTR0), 0);
    }
}
