//! ARM7TDMI register file with banking by mode.
//!
//! The visible registers R0–R15 are kept in one array `r`. When the mode changes,
//! R8–R14 are saved to the "drawers" of the old bank and loaded from the drawers
//! of the new one. Access to registers on the
//! hot path is therefore plain indexing, without a `match` on the mode.
//!
//! | Register  | Banked in                            |
//! |-----------|--------------------------------------|
//! | R0–R7     | nowhere (shared)                     |
//! | R8–R12    | FIQ only                             |
//! | R13, R14  | FIQ, IRQ, SVC, ABT, UND (User=Sys)   |
//! | R15 (PC)  | nowhere                              |
//! | SPSR      | FIQ, IRQ, SVC, ABT, UND              |

use super::mode::{Bank, Mode};
use super::psr::Psr;
use crate::state::{Snapshot, StateReader, StateWriter};

pub const SP: usize = 13;
pub const LR: usize = 14;
pub const PC: usize = 15;

#[derive(Clone, Debug)]
pub struct Registers {
    /// Registers visible in the current mode.
    r: [u32; 16],
    cpsr: Psr,
    /// Cached mode from `cpsr`, so that `mode()` cannot fail.
    mode: Mode,
    /// SPSR per bank. The `Bank::User` entry is unused (User/System have no SPSR).
    spsr: [Psr; Bank::COUNT],
    /// Saved R13/R14 for every bank. The entry of the active bank is out of date
    /// (the live values are in `r`); it is updated when leaving the bank.
    sp_lr: [[u32; 2]; Bank::COUNT],
    /// R8–R12 of the non-FIQ modes, put aside while in FIQ.
    hi_regs_usr: [u32; 5],
    /// R8–R12 of FIQ mode, put aside while in other modes.
    hi_regs_fiq: [u32; 5],
}

impl Registers {
    /// State after a hardware reset: Supervisor mode, I=1, F=1, T=0, PC=0.
    pub fn new() -> Self {
        let mode = Mode::Supervisor;
        Self {
            r: [0; 16],
            cpsr: Psr::new(Psr::I | Psr::F | mode.bits()),
            mode,
            spsr: [Psr::default(); Bank::COUNT],
            sp_lr: [[0; 2]; Bank::COUNT],
            hi_regs_usr: [0; 5],
            hi_regs_fiq: [0; 5],
        }
    }

    // ---- general registers ------------------------------------------------

    /// Reads `Rn` in the current mode. `n` is the 4-bit field of the instruction (0..=15).
    #[inline]
    pub fn get(&self, n: usize) -> u32 {
        self.r[n]
    }

    #[inline]
    pub fn set(&mut self, n: usize, value: u32) {
        self.r[n] = value;
    }

    pub fn pc(&self) -> u32 {
        self.r[PC]
    }
    pub fn set_pc(&mut self, value: u32) {
        self.r[PC] = value
    }
    pub fn sp(&self) -> u32 {
        self.r[SP]
    }
    pub fn lr(&self) -> u32 {
        self.r[LR]
    }

    /// Reads a **User mode** register regardless of the current mode
    /// (needed for `LDM/STM` with `^` without PC).
    pub fn get_user(&self, n: usize) -> u32 {
        match (n, self.mode.bank()) {
            (8..=12, Bank::Fiq) => self.hi_regs_usr[n - 8],
            (SP | LR, Bank::User) => self.r[n],
            (SP | LR, _) => self.sp_lr[Bank::User.index()][n - SP],
            _ => self.r[n],
        }
    }

    /// Writes a **User mode** register regardless of the current mode.
    pub fn set_user(&mut self, n: usize, value: u32) {
        match (n, self.mode.bank()) {
            (8..=12, Bank::Fiq) => self.hi_regs_usr[n - 8] = value,
            (SP | LR, Bank::User) => self.r[n] = value,
            (SP | LR, _) => self.sp_lr[Bank::User.index()][n - SP] = value,
            _ => self.r[n] = value,
        }
    }

    // ---- CPSR / SPSR ----------------------------------------------------

    pub fn cpsr(&self) -> Psr {
        self.cpsr
    }
    pub fn mode(&self) -> Mode {
        self.mode
    }
    pub fn thumb(&self) -> bool {
        self.cpsr.thumb()
    }

    pub fn set_thumb(&mut self, on: bool) {
        self.cpsr.set_thumb(on)
    }
    pub fn set_irq_disabled(&mut self, on: bool) {
        self.cpsr.set_irq_disabled(on)
    }
    pub fn set_fiq_disabled(&mut self, on: bool) {
        self.cpsr.set_fiq_disabled(on)
    }

    pub fn set_nzcv(&mut self, n: bool, z: bool, c: bool, v: bool) {
        self.cpsr.set_n(n);
        self.cpsr.set_z(z);
        self.cpsr.set_c(c);
        self.cpsr.set_v(v);
    }

    /// Copies only the NZCV flags from `p` (fast path for ALU instructions).
    #[inline]
    pub fn set_cpsr_flags(&mut self, p: Psr) {
        const MASK: u32 = 0xF000_0000;
        self.cpsr = Psr::new((self.cpsr.bits() & !MASK) | (p.bits() & MASK));
    }

    /// Writes the whole CPSR, switching the register bank if the mode has changed.
    ///
    /// Hardware decision: an invalid mode code (e.g. 0x00) gives undefined
    /// behaviour on the ARM7TDMI. Here we keep the previous mode and write the
    /// remaining bits, so the emulator never enters a state in which it is unclear
    /// which bank is active.
    pub fn set_cpsr(&mut self, value: u32) {
        let new_mode = Mode::from_bits(value).unwrap_or(self.mode);
        self.switch_bank(new_mode);
        self.mode = new_mode;
        self.cpsr = Psr::new((value & !Psr::MODE_MASK) | new_mode.bits());
    }

    /// SPSR of the current mode.
    ///
    /// In User/System there is no SPSR (reading it is "unpredictable"). We then return
    /// CPSR, as most emulators do, which keeps a sensible
    /// result for `MRS Rd, SPSR` in the wrong mode.
    pub fn spsr(&self) -> Psr {
        if self.mode.has_spsr() {
            self.spsr[self.mode.bank().index()]
        } else {
            self.cpsr
        }
    }

    /// Writes the SPSR of the current mode; ignored in User/System.
    pub fn set_spsr(&mut self, value: u32) {
        if self.mode.has_spsr() {
            self.spsr[self.mode.bank().index()] = Psr::new(value);
        }
    }

    /// `CPSR := SPSR` (return from an exception: `MOVS PC, LR`, `SUBS PC, LR, #4`, `LDM ^`).
    /// Does nothing in User/System.
    pub fn restore_cpsr_from_spsr(&mut self) {
        if self.mode.has_spsr() {
            let saved = self.spsr();
            self.set_cpsr(saved.bits());
        }
    }

    // ---- internal -----------------------------------------------------

    /// Moves the live R8–R14 to the drawers of the old bank and loads the drawers of the new one.
    fn switch_bank(&mut self, new_mode: Mode) {
        let old = self.mode.bank();
        let new = new_mode.bank();
        if old == new {
            return;
        }

        // R13/R14
        self.sp_lr[old.index()] = [self.r[SP], self.r[LR]];
        [self.r[SP], self.r[LR]] = self.sp_lr[new.index()];

        // R8–R12 differ only for FIQ; on a bank change
        // at most one of (old, new) can be FIQ.
        if old == Bank::Fiq {
            self.hi_regs_fiq.copy_from_slice(&self.r[8..13]);
            self.r[8..13].copy_from_slice(&self.hi_regs_usr);
        } else if new == Bank::Fiq {
            self.hi_regs_usr.copy_from_slice(&self.r[8..13]);
            self.r[8..13].copy_from_slice(&self.hi_regs_fiq);
        }
    }
}

impl Default for Registers {
    fn default() -> Self {
        Self::new()
    }
}

impl Snapshot for Registers {
    fn save(&self, w: &mut StateWriter) {
        self.r.iter().for_each(|&v| w.u32(v));
        w.u32(self.cpsr.bits());
        self.spsr.iter().for_each(|p| w.u32(p.bits()));
        self.sp_lr.iter().flatten().for_each(|&v| w.u32(v));
        self.hi_regs_usr
            .iter()
            .chain(&self.hi_regs_fiq)
            .for_each(|&v| w.u32(v));
    }

    fn load(&mut self, r: &mut StateReader) {
        self.r.iter_mut().for_each(|v| *v = r.u32());
        self.cpsr = Psr::new(r.u32());
        self.mode = Mode::from_bits(self.cpsr.bits()).unwrap_or(Mode::Supervisor);
        self.spsr.iter_mut().for_each(|p| *p = Psr::new(r.u32()));
        self.sp_lr.iter_mut().flatten().for_each(|v| *v = r.u32());
        self.hi_regs_usr
            .iter_mut()
            .chain(&mut self.hi_regs_fiq)
            .for_each(|v| *v = r.u32());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn regs_in(mode: Mode) -> Registers {
        let mut r = Registers::new();
        r.set_cpsr(mode.bits());
        r
    }

    #[test]
    fn reset_state() {
        let r = Registers::new();
        assert_eq!(r.mode(), Mode::Supervisor);
        assert!(r.cpsr().irq_disabled() && r.cpsr().fiq_disabled());
        assert!(!r.thumb());
        assert_eq!(r.pc(), 0);
        assert_eq!(r.cpsr().bits(), 0xD3);
    }

    #[test]
    fn low_registers_are_shared_between_all_modes() {
        let mut r = regs_in(Mode::User);
        for i in 0..=7 {
            r.set(i, 0x100 + i as u32);
        }
        for m in [
            Mode::Fiq,
            Mode::Irq,
            Mode::Supervisor,
            Mode::Abort,
            Mode::Undefined,
        ] {
            r.set_cpsr(m.bits());
            for i in 0..=7 {
                assert_eq!(r.get(i), 0x100 + i as u32, "R{i} w {m:?}");
            }
        }
    }

    #[test]
    fn sp_lr_are_banked_per_exception_mode() {
        let modes = [
            Mode::User,
            Mode::Fiq,
            Mode::Irq,
            Mode::Supervisor,
            Mode::Abort,
            Mode::Undefined,
        ];
        let mut r = regs_in(Mode::User);
        for (k, m) in modes.iter().enumerate() {
            r.set_cpsr(m.bits());
            r.set(SP, 0xA000 + k as u32);
            r.set(LR, 0xB000 + k as u32);
        }
        // Second round: every mode should keep its own values.
        for (k, m) in modes.iter().enumerate() {
            r.set_cpsr(m.bits());
            assert_eq!(r.sp(), 0xA000 + k as u32, "SP w {m:?}");
            assert_eq!(r.lr(), 0xB000 + k as u32, "LR w {m:?}");
        }
    }

    #[test]
    fn user_and_system_share_sp_lr() {
        let mut r = regs_in(Mode::User);
        r.set(SP, 0x1234);
        r.set(LR, 0x5678);
        r.set_cpsr(Mode::System.bits());
        assert_eq!((r.sp(), r.lr()), (0x1234, 0x5678));
    }

    #[test]
    fn r8_to_r12_are_banked_only_in_fiq() {
        let mut r = regs_in(Mode::System);
        for i in 8..=12 {
            r.set(i, i as u32);
        }
        r.set_cpsr(Mode::Fiq.bits());
        for i in 8..=12 {
            r.set(i, 0xF00 + i as u32);
        }
        // IRQ sees the "ordinary" registers, not the FIQ ones.
        r.set_cpsr(Mode::Irq.bits());
        for i in 8..=12 {
            assert_eq!(r.get(i), i as u32);
        }
        // Returning to FIQ restores the FIQ ones.
        r.set_cpsr(Mode::Fiq.bits());
        for i in 8..=12 {
            assert_eq!(r.get(i), 0xF00 + i as u32);
        }
        // FIQ -> System directly as well.
        r.set_cpsr(Mode::System.bits());
        for i in 8..=12 {
            assert_eq!(r.get(i), i as u32);
        }
    }

    #[test]
    fn pc_is_never_banked() {
        let mut r = regs_in(Mode::System);
        r.set_pc(0x0800_0000);
        for m in [
            Mode::Fiq,
            Mode::Irq,
            Mode::Supervisor,
            Mode::Abort,
            Mode::Undefined,
        ] {
            r.set_cpsr(m.bits());
            assert_eq!(r.pc(), 0x0800_0000);
        }
    }

    #[test]
    fn spsr_is_per_mode_and_absent_in_user_system() {
        let mut r = regs_in(Mode::Irq);
        r.set_spsr(0x6000_001F);
        r.set_cpsr(Mode::Supervisor.bits());
        r.set_spsr(0x1000_0010);
        r.set_cpsr(Mode::Irq.bits());
        assert_eq!(r.spsr().bits(), 0x6000_001F);
        r.set_cpsr(Mode::Supervisor.bits());
        assert_eq!(r.spsr().bits(), 0x1000_0010);

        // User/System: writes are ignored, reads return CPSR.
        r.set_cpsr(Mode::System.bits());
        r.set_spsr(0xDEAD_BEEF);
        assert_eq!(r.spsr(), r.cpsr());
        r.set_cpsr(Mode::Irq.bits());
        assert_eq!(r.spsr().bits(), 0x6000_001F);
    }

    #[test]
    fn set_cpsr_with_invalid_mode_keeps_current_mode() {
        let mut r = regs_in(Mode::Irq);
        r.set(SP, 0x42);
        r.set_cpsr(0xF000_0000); // mode 0b00000 = invalid
        assert_eq!(r.mode(), Mode::Irq);
        assert_eq!(r.sp(), 0x42);
        assert_eq!(r.cpsr().bits(), 0xF000_0000 | Mode::Irq.bits());
    }

    #[test]
    fn set_cpsr_changes_thumb_without_changing_bank() {
        let mut r = regs_in(Mode::System);
        r.set(SP, 7);
        r.set_cpsr(Mode::System.bits() | Psr::T);
        assert!(r.thumb());
        assert_eq!(r.sp(), 7);
    }

    #[test]
    fn restore_cpsr_from_spsr_switches_mode_and_banks() {
        let mut r = regs_in(Mode::System);
        r.set(SP, 0x0300_7F00);
        r.set(LR, 0x0800_0100);
        // "Entering an IRQ": SPSR_irq := CPSR, then the mode change.
        let saved = r.cpsr().bits();
        r.set_cpsr(Mode::Irq.bits() | Psr::I);
        r.set_spsr(saved);
        assert_eq!(r.mode(), Mode::Irq);
        assert_ne!(r.sp(), 0x0300_7F00);
        // "Return": CPSR := SPSR_irq.
        r.restore_cpsr_from_spsr();
        assert_eq!(r.mode(), Mode::System);
        assert_eq!(r.sp(), 0x0300_7F00);
        assert_eq!(r.lr(), 0x0800_0100);
    }

    #[test]
    fn restore_cpsr_from_spsr_is_noop_in_system() {
        let mut r = regs_in(Mode::System);
        let before = r.cpsr();
        r.restore_cpsr_from_spsr();
        assert_eq!(r.cpsr(), before);
    }

    #[test]
    fn user_bank_access_from_privileged_modes() {
        let mut r = regs_in(Mode::User);
        r.set(SP, 0x111);
        r.set(LR, 0x222);
        r.set(9, 0x999);

        // From IRQ: the user's SP/LR are in the drawer, R9 is shared.
        r.set_cpsr(Mode::Irq.bits());
        assert_eq!(r.get_user(SP), 0x111);
        assert_eq!(r.get_user(LR), 0x222);
        assert_eq!(r.get_user(9), 0x999);
        r.set_user(SP, 0x333);
        assert_eq!(r.get_user(SP), 0x333);
        assert_ne!(r.sp(), 0x333, "a user-bank write must not touch SP_irq");

        // From FIQ: the user's R8–R12 are in the drawer.
        r.set_cpsr(Mode::Fiq.bits());
        r.set(9, 0xF9);
        assert_eq!(r.get_user(9), 0x999);
        r.set_user(9, 0x888);
        assert_eq!(r.get(9), 0xF9);

        // Returning to User sees the values written.
        r.set_cpsr(Mode::User.bits());
        assert_eq!((r.sp(), r.get(9)), (0x333, 0x888));
    }

    #[test]
    fn user_bank_access_in_user_mode_is_plain_access() {
        let mut r = regs_in(Mode::User);
        r.set_user(SP, 5);
        assert_eq!(r.sp(), 5);
        assert_eq!(r.get_user(SP), 5);
    }

    #[test]
    fn set_nzcv_only_touches_flags() {
        let mut r = regs_in(Mode::System);
        r.set_nzcv(true, false, true, false);
        assert_eq!(r.cpsr().bits(), 0xA000_001F);
        assert_eq!(r.mode(), Mode::System);
    }
}
