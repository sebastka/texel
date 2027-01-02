//! What compiled code calls, for what it leaves to the interpreters.

use crate::bus::Bus;
use crate::cpu::Cpu;
use crate::cpu::fpu::CAUSES;

/// Runs one instruction of a block through the interpreter: `instr`, at
/// `pc`; `delay`: in a branch's delay slot, where `cpu.next` is where the
/// branch goes. The block has put the registers and the time in place.
/// Not 0: the block must stop there, the processor is where it goes on.
pub fn exec(cpu: &mut Cpu, bus: &mut Bus, instr: u32, pc: u32, delay: u32) -> u32 {
    let mode = cpu.mode;
    let target = (delay != 0).then_some(cpu.next);
    let raised = cpu.step_compiled(bus, instr, pc, target);
    // (Causes: blocks go on as if there were none, see `float`.)
    let causes = instr >> 26 == 0x11 && cpu.fcsr & CAUSES != 0;
    u32::from(causes || raised || cpu.mode != mode || bus.remapped || !bus.code_written.is_empty())
}

/// `rsp`'s `how`: an instruction that only changes the RSP's registers and
/// memory; or one that may concern the rest of the console, outside or in a
/// delay slot (the RSP's `next` is where its branch goes).
pub const ALONE: u32 = 0;
pub const OUT: u32 = 1;
pub const IN_DELAY: u32 = 2;

/// Runs one instruction of the RSP's through the interpreter. Not 0: the
/// block must stop there.
pub fn rsp(bus: &mut Bus, instr: u32, pc: u32, how: u32) -> u32 {
    let sp = &mut bus.sp;
    if how == ALONE {
        sp.execute(instr, pc);
        return 0;
    }
    let delay = how == IN_DELAY;
    sp.pc = if delay { sp.next } else { (pc + 4) & 0xFFC };
    sp.next = (sp.pc + 4) & 0xFFC;
    sp.delay = 0;
    sp.landed = (delay || pc == 0xFFC).into();
    let act = sp.execute(instr, pc);
    let stopped = bus.act(act);
    u32::from(stopped || bus.sp.changed)
}
