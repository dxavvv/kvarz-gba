//! ARM7TDMI CPU: state, pipeline, exceptions. The instruction decoders are in [`arm`] and [`thumb`].
//!
//! ## Pipeline model
//!
//! We keep an invariant: at the beginning of `step`, register R15 = `A + 8` (ARM) or
//! `A + 4` (Thumb), where `A` is the address of the instruction being executed, `pipe[0]` is its
//! opcode and `pipe[1]` the opcode of the next one. Reading R15 in an instruction therefore gives
//! exactly the value known from hardware, with no corrections. Writing to PC
//! (a jump) clears the pipeline and fetches two new opcodes ([`Cpu::write_pc`]).

pub mod alu;
mod arm;
pub mod mode;
mod mulflags;
pub mod psr;
pub mod registers;
mod thumb;

pub use mode::{Bank, Mode};
pub use psr::Psr;
pub use registers::{LR, PC, Registers, SP};

use crate::bios;
use crate::bus::Bus;
use crate::state::{Snapshot, StateReader, StateWriter};

/// Start address of the cartridge ROM (Wait State 0), the entry point after the BIOS.
pub const ROM_ENTRY: u32 = 0x0800_0000;

// Exception vectors.
const VEC_RESET: u32 = 0x00;
const VEC_UNDEF: u32 = 0x04;
const VEC_SWI: u32 = 0x08;
const VEC_IRQ: u32 = 0x18;

#[derive(Clone, Debug)]
pub struct Cpu {
    pub regs: Registers,
    /// Opcodes in the pipeline: [0] = being executed, [1] = next.
    pipe: [u32; 2],
    /// Set by `write_pc`; `step` then does not fetch another opcode.
    pub(crate) flushed: bool,
    /// `true` = SWI is handled by [`bios`] in Rust (HLE) instead of a real BIOS.
    pub hle_bios: bool,
    /// Set by the HLE `IntrWait` when the SWI is executed again after
    /// waking up (so that the flags are not discarded a second time).
    pub(crate) swi_retry: bool,
}

impl Default for Cpu {
    fn default() -> Self {
        Self::new()
    }
}

impl Cpu {
    /// CPU in the state after a hardware reset (runs the BIOS from 0x0000_0000).
    /// The pipeline is empty: call [`Cpu::reset_pipeline`] before the first `step`.
    pub fn new() -> Self {
        Self {
            regs: Registers::new(),
            pipe: [0; 2],
            flushed: false,
            hle_bios: false,
            swi_retry: false,
        }
    }

    /// The state in which the BIOS leaves the processor just before the jump to ROM
    /// (skipping the start-up animation). Values after GBATEK, "BIOS Memory Map"
    /// / "GBA Reset": SP_svc=0x03007FE0, SP_irq=0x03007FA0, SP_usr=0x03007F00.
    pub fn skip_bios(&mut self) {
        let r = &mut self.regs;
        r.set_cpsr(Mode::Irq.bits() | Psr::I | Psr::F);
        r.set(SP, 0x0300_7FA0);
        r.set_cpsr(Mode::Supervisor.bits() | Psr::I | Psr::F);
        r.set(SP, 0x0300_7FE0);
        // The BIOS finishes in System mode with the I/F flags cleared.
        r.set_cpsr(Mode::System.bits());
        r.set(SP, 0x0300_7F00);
        r.set_pc(ROM_ENTRY);
    }

    /// Fills the pipeline from the current value of PC (treated as the target address).
    pub fn reset_pipeline<B: Bus>(&mut self, bus: &mut B) {
        if self.regs.thumb() {
            let pc = self.regs.pc() & !1;
            self.pipe[0] = bus.fetch16(pc) as u32;
            self.pipe[1] = bus.fetch16(pc.wrapping_add(2)) as u32;
            self.regs.set_pc(pc.wrapping_add(4));
        } else {
            let pc = self.regs.pc() & !3;
            self.pipe[0] = bus.fetch32(pc);
            self.pipe[1] = bus.fetch32(pc.wrapping_add(4));
            self.regs.set_pc(pc.wrapping_add(8));
        }
    }

    /// Write to PC (a jump): aligns the address to the ARM/Thumb state and clears the pipeline.
    pub(crate) fn write_pc<B: Bus>(&mut self, bus: &mut B, target: u32) {
        self.regs.set_pc(target);
        self.reset_pipeline(bus);
        self.flushed = true;
    }

    /// Address of the next instruction to execute (according to the pipeline invariant).
    pub fn next_instruction_addr(&self) -> u32 {
        self.regs
            .pc()
            .wrapping_sub(if self.regs.thumb() { 4 } else { 8 })
    }

    /// Executes one instruction (or enters an IRQ).
    ///
    /// Note: an instruction that changes the ARM/Thumb state through `MSR` does not flush the pipeline
    /// (as on hardware); switching happens only through `BX` or a return from an exception.
    pub fn step<B: Bus>(&mut self, bus: &mut B) {
        if bus.irq_pending() && !self.regs.cpsr().irq_disabled() {
            self.enter_irq(bus);
            return;
        }

        // The opcode at A+8 (ARM) / A+4 (Thumb) is fetched BEFORE the instruction is executed,
        // as hardware does in the execute phase. A write to memory just
        // ahead of PC therefore does not change instructions already fetched (jsmolka nes, test 1).
        let opcode = self.pipe[0];
        self.pipe[0] = self.pipe[1];
        self.flushed = false;
        let pc = self.regs.pc();

        if self.regs.thumb() {
            self.pipe[1] = bus.fetch16(pc) as u32;
            self.exec_thumb(bus, opcode as u16);
            if !self.flushed {
                self.regs.set_pc(self.regs.pc().wrapping_add(2));
            }
        } else {
            self.pipe[1] = bus.fetch32(pc);
            self.exec_arm(bus, opcode);
            if !self.flushed {
                self.regs.set_pc(self.regs.pc().wrapping_add(4));
            }
        }
    }

    // ---- exceptions --------------------------------------------------------

    /// Entering an exception: SPSR_new := CPSR, mode change, I=1, T=0, LR, jump to the vector.
    fn enter_exception<B: Bus>(&mut self, bus: &mut B, mode: Mode, vector: u32, lr: u32) {
        let old = self.regs.cpsr().bits();
        let new = (old & !(Psr::MODE_MASK | Psr::T)) | mode.bits() | Psr::I;
        self.regs.set_cpsr(new);
        self.regs.set_spsr(old);
        self.regs.set(LR, lr);
        self.write_pc(bus, vector);
    }

    fn enter_irq<B: Bus>(&mut self, bus: &mut B) {
        // Entering an interrupt takes 2S+1N (ARM7TDMI): before the pipeline reloads, the CPU fetches
        // one more opcode from the old PC and discards it. (SWI has this "for free", because it fetches
        // within its own instruction.)
        let pc = self.regs.pc();
        if self.regs.thumb() {
            bus.fetch16(pc);
        } else {
            bus.fetch32(pc);
        }
        // LR = address of the next instruction + 4 (the handler returns with SUBS PC, LR, #4).
        let lr = self.next_instruction_addr().wrapping_add(4);
        self.enter_exception(bus, Mode::Irq, VEC_IRQ, lr);
    }

    /// Undefined instruction (including coprocessors, which the GBA does not have).
    fn enter_undefined<B: Bus>(&mut self, bus: &mut B) {
        let lr = self.next_instruction_addr().wrapping_add(self.instr_size());
        self.enter_exception(bus, Mode::Undefined, VEC_UNDEF, lr);
    }

    /// SWI: HLE or a real exception. `num` is the BIOS function number.
    fn software_interrupt<B: Bus>(&mut self, bus: &mut B, num: u8) {
        if self.hle_bios {
            bios::hle_swi(self, bus, num);
        } else {
            let lr = self.next_instruction_addr().wrapping_add(self.instr_size());
            self.enter_exception(bus, Mode::Supervisor, VEC_SWI, lr);
        }
    }

    /// Hardware reset (vector 0, SVC mode), used after `SoftReset`.
    pub fn hard_reset<B: Bus>(&mut self, bus: &mut B) {
        self.regs = Registers::new();
        self.regs.set_pc(VEC_RESET);
        self.reset_pipeline(bus);
        self.flushed = true;
    }

    #[inline]
    fn instr_size(&self) -> u32 {
        if self.regs.thumb() { 2 } else { 4 }
    }

    #[inline]
    fn check_cond(&self, cond: u32) -> bool {
        let p = self.regs.cpsr();
        match cond {
            0x0 => p.z(),
            0x1 => !p.z(),
            0x2 => p.c(),
            0x3 => !p.c(),
            0x4 => p.n(),
            0x5 => !p.n(),
            0x6 => p.v(),
            0x7 => !p.v(),
            0x8 => p.c() && !p.z(),
            0x9 => !p.c() || p.z(),
            0xA => p.n() == p.v(),
            0xB => p.n() != p.v(),
            0xC => !p.z() && p.n() == p.v(),
            0xD => p.z() || p.n() != p.v(),
            0xE => true,
            _ => false, // 0xF: "never" on the ARM7TDMI
        }
    }

    #[inline]
    fn set_nz(&mut self, value: u32) {
        let mut p = self.regs.cpsr();
        p.set_n(value >> 31 != 0);
        p.set_z(value == 0);
        self.regs.set_cpsr_flags(p);
    }

    // ---- memory access with ARM7 semantics -----------------------------

    /// LDR: an unaligned read is rotated so that the byte at the address ends up at the bottom.
    #[inline]
    fn load32<B: Bus>(bus: &mut B, addr: u32) -> u32 {
        bus.read32(addr).rotate_right((addr & 3) * 8)
    }

    /// LDRH: an unaligned read is rotated by 8 bits.
    #[inline]
    fn load16<B: Bus>(bus: &mut B, addr: u32) -> u32 {
        let v = bus.read16(addr) as u32;
        if addr & 1 != 0 { v.rotate_right(8) } else { v }
    }

    /// LDRSH: at an unaligned address it behaves like LDRSB.
    #[inline]
    fn load16_signed<B: Bus>(bus: &mut B, addr: u32) -> u32 {
        if addr & 1 != 0 {
            bus.read8(addr) as i8 as i32 as u32
        } else {
            bus.read16(addr) as i16 as i32 as u32
        }
    }
}

impl Snapshot for Cpu {
    fn save(&self, w: &mut StateWriter) {
        self.regs.save(w);
        self.pipe.iter().for_each(|&v| w.u32(v));
        w.bool(self.swi_retry);
    }

    fn load(&mut self, r: &mut StateReader) {
        self.regs.load(r);
        self.pipe.iter_mut().for_each(|v| *v = r.u32());
        self.swi_retry = r.bool();
        self.flushed = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::FlatBus;

    /// Loads an ARM program at address 0 and runs `n` instructions.
    pub(crate) fn run_arm(program: &[u32], n: usize) -> (Cpu, FlatBus) {
        let mut bus = FlatBus::new(0x10000);
        for (i, w) in program.iter().enumerate() {
            bus.write32(i as u32 * 4, *w);
        }
        let mut cpu = Cpu::new();
        cpu.regs.set_cpsr(Mode::System.bits());
        cpu.regs.set_pc(0);
        cpu.reset_pipeline(&mut bus);
        for _ in 0..n {
            cpu.step(&mut bus);
        }
        (cpu, bus)
    }

    /// Like `run_arm`, but in Thumb state.
    pub(crate) fn run_thumb(program: &[u16], n: usize) -> (Cpu, FlatBus) {
        let mut bus = FlatBus::new(0x10000);
        for (i, h) in program.iter().enumerate() {
            bus.write16(i as u32 * 2, *h);
        }
        let mut cpu = Cpu::new();
        cpu.regs.set_cpsr(Mode::System.bits() | Psr::T);
        cpu.regs.set_pc(0);
        cpu.reset_pipeline(&mut bus);
        for _ in 0..n {
            cpu.step(&mut bus);
        }
        (cpu, bus)
    }

    #[test]
    fn new_cpu_starts_in_reset_state() {
        let cpu = Cpu::new();
        assert_eq!(cpu.regs.mode(), Mode::Supervisor);
        assert_eq!(cpu.regs.pc(), 0);
    }

    #[test]
    fn skip_bios_matches_post_bios_state() {
        let mut cpu = Cpu::new();
        cpu.skip_bios();
        let r = &mut cpu.regs;
        assert_eq!(r.mode(), Mode::System);
        assert_eq!(r.cpsr().bits(), 0x1F);
        assert_eq!(r.pc(), ROM_ENTRY);
        assert_eq!(r.sp(), 0x0300_7F00);

        r.set_cpsr(Mode::Irq.bits());
        assert_eq!(r.sp(), 0x0300_7FA0);
        r.set_cpsr(Mode::Supervisor.bits());
        assert_eq!(r.sp(), 0x0300_7FE0);
    }

    #[test]
    fn pc_reads_as_instruction_address_plus_eight_in_arm() {
        // mov r0, pc   (at address 0 -> r0 = 8)
        let (cpu, _) = run_arm(&[0xE1A0_000F], 1);
        assert_eq!(cpu.regs.get(0), 8);
        assert_eq!(cpu.regs.pc(), 12); // next instruction (4) + 8
    }

    #[test]
    fn condition_codes() {
        let mut cpu = Cpu::new();
        cpu.regs.set_nzcv(false, true, false, false);
        assert!(cpu.check_cond(0x0) && !cpu.check_cond(0x1));
        assert!(cpu.check_cond(0x9) && cpu.check_cond(0xD) && !cpu.check_cond(0x8));
        assert!(cpu.check_cond(0xE) && !cpu.check_cond(0xF));
        cpu.regs.set_nzcv(true, false, false, true);
        assert!(cpu.check_cond(0xA) && cpu.check_cond(0xC) && !cpu.check_cond(0xB));
    }

    #[test]
    fn undefined_instruction_enters_undefined_mode() {
        // 0xE7F000F0 = the classic undefined instruction (bits 27-25 = 011, bit 4 = 1)
        let (cpu, _) = run_arm(&[0xE7F0_00F0], 1);
        assert_eq!(cpu.regs.mode(), Mode::Undefined);
        assert_eq!(cpu.regs.lr(), 4);
        assert!(cpu.regs.cpsr().irq_disabled());
        assert_eq!(cpu.regs.spsr().bits() & 0x1F, Mode::System.bits());
    }
}
