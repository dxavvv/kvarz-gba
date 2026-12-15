//! Plik rejestrów ARM7TDMI z bankowaniem per tryb.
//!
//! Widoczne rejestry R0–R15 trzymamy w jednej tablicy `r`. Przy zmianie trybu
//! zawartość R8–R14 jest zapisywana do „szuflad" starego banku, a z szuflad
//! nowego banku ładowana z powrotem. Dzięki temu dostęp do rejestrów w
//! gorącej ścieżce to zwykłe indeksowanie, bez `match` po trybie.
//!
//! | Rejestr   | Zbankowany w                         |
//! |-----------|--------------------------------------|
//! | R0–R7     | nigdzie (wspólne)                    |
//! | R8–R12    | tylko FIQ                            |
//! | R13, R14  | FIQ, IRQ, SVC, ABT, UND (User=Sys)   |
//! | R15 (PC)  | nigdzie                              |
//! | SPSR      | FIQ, IRQ, SVC, ABT, UND              |

use super::mode::{Bank, Mode};
use super::psr::Psr;
use crate::state::{Snapshot, StateReader, StateWriter};

pub const SP: usize = 13;
pub const LR: usize = 14;
pub const PC: usize = 15;

#[derive(Clone, Debug)]
pub struct Registers {
    /// Rejestry widoczne w bieżącym trybie.
    r: [u32; 16],
    cpsr: Psr,
    /// Cache trybu z `cpsr` – dzięki temu `mode()` nie może zawieść.
    mode: Mode,
    /// SPSR per bank. Wpis `Bank::User` jest nieużywany (User/System nie mają SPSR).
    spsr: [Psr; Bank::COUNT],
    /// Zapisane R13/R14 dla każdego banku. Wpis aktywnego banku jest nieaktualny
    /// (żywe wartości są w `r`) – aktualizujemy go przy opuszczaniu banku.
    sp_lr: [[u32; 2]; Bank::COUNT],
    /// R8–R12 trybów nie-FIQ, odłożone na czas pracy w FIQ.
    hi_regs_usr: [u32; 5],
    /// R8–R12 trybu FIQ, odłożone na czas pracy w innych trybach.
    hi_regs_fiq: [u32; 5],
}

impl Registers {
    /// Stan po resecie sprzętowym: tryb Supervisor, I=1, F=1, T=0, PC=0.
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

    // ---- rejestry ogólne ------------------------------------------------

    /// Odczyt `Rn` w bieżącym trybie. `n` to 4-bitowe pole z instrukcji (0..=15).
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

    /// Odczyt rejestru **trybu User** niezależnie od bieżącego trybu
    /// (potrzebne dla `LDM/STM` z `^` bez PC).
    pub fn get_user(&self, n: usize) -> u32 {
        match (n, self.mode.bank()) {
            (8..=12, Bank::Fiq) => self.hi_regs_usr[n - 8],
            (SP | LR, Bank::User) => self.r[n],
            (SP | LR, _) => self.sp_lr[Bank::User.index()][n - SP],
            _ => self.r[n],
        }
    }

    /// Zapis rejestru **trybu User** niezależnie od bieżącego trybu.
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

    /// Kopiuje z `p` tylko flagi NZCV (szybka ścieżka dla instrukcji ALU).
    #[inline]
    pub fn set_cpsr_flags(&mut self, p: Psr) {
        const MASK: u32 = 0xF000_0000;
        self.cpsr = Psr::new((self.cpsr.bits() & !MASK) | (p.bits() & MASK));
    }

    /// Zapisuje cały CPSR, w tym przełącza bank rejestrów, jeśli zmienił się tryb.
    ///
    /// Decyzja sprzętowa: nieprawidłowy kod trybu (np. 0x00) daje na ARM7TDMI
    /// zachowanie nieokreślone. Tu zachowujemy dotychczasowy tryb, a resztę
    /// bitów zapisujemy – emulator nigdy nie wpada w stan, w którym nie wiadomo,
    /// który bank jest aktywny.
    pub fn set_cpsr(&mut self, value: u32) {
        let new_mode = Mode::from_bits(value).unwrap_or(self.mode);
        self.switch_bank(new_mode);
        self.mode = new_mode;
        self.cpsr = Psr::new((value & !Psr::MODE_MASK) | new_mode.bits());
    }

    /// SPSR bieżącego trybu.
    ///
    /// W User/System SPSR nie istnieje (odczyt jest „unpredictable"). Zwracamy
    /// wtedy CPSR – tak robi większość emulatorów i zachowuje to sensowny
    /// wynik dla `MRS Rd, SPSR` w złym trybie.
    pub fn spsr(&self) -> Psr {
        if self.mode.has_spsr() {
            self.spsr[self.mode.bank().index()]
        } else {
            self.cpsr
        }
    }

    /// Zapis SPSR bieżącego trybu; w User/System ignorowany.
    pub fn set_spsr(&mut self, value: u32) {
        if self.mode.has_spsr() {
            self.spsr[self.mode.bank().index()] = Psr::new(value);
        }
    }

    /// `CPSR := SPSR` (powrót z wyjątku: `MOVS PC, LR`, `SUBS PC, LR, #4`, `LDM ^`).
    /// W User/System nic nie robi.
    pub fn restore_cpsr_from_spsr(&mut self) {
        if self.mode.has_spsr() {
            let saved = self.spsr();
            self.set_cpsr(saved.bits());
        }
    }

    // ---- wewnętrzne -----------------------------------------------------

    /// Przenosi żywe R8–R14 do szuflad starego banku i ładuje szuflady nowego.
    fn switch_bank(&mut self, new_mode: Mode) {
        let old = self.mode.bank();
        let new = new_mode.bank();
        if old == new {
            return;
        }

        // R13/R14
        self.sp_lr[old.index()] = [self.r[SP], self.r[LR]];
        [self.r[SP], self.r[LR]] = self.sp_lr[new.index()];

        // R8–R12 różnią się tylko dla FIQ; przy zmianie banku
        // dokładnie jeden z (old, new) może być FIQ.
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
        // Drugi obieg: każdy tryb ma zachować własne wartości.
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
        // IRQ widzi rejestry „zwykłe", nie FIQ-owe.
        r.set_cpsr(Mode::Irq.bits());
        for i in 8..=12 {
            assert_eq!(r.get(i), i as u32);
        }
        // Powrót do FIQ przywraca FIQ-owe.
        r.set_cpsr(Mode::Fiq.bits());
        for i in 8..=12 {
            assert_eq!(r.get(i), 0xF00 + i as u32);
        }
        // FIQ -> System bezpośrednio też.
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

        // User/System: zapis ignorowany, odczyt zwraca CPSR.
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
        r.set_cpsr(0xF000_0000); // tryb 0b00000 = nieprawidłowy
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
        // „Wejście w IRQ": SPSR_irq := CPSR, potem zmiana trybu.
        let saved = r.cpsr().bits();
        r.set_cpsr(Mode::Irq.bits() | Psr::I);
        r.set_spsr(saved);
        assert_eq!(r.mode(), Mode::Irq);
        assert_ne!(r.sp(), 0x0300_7F00);
        // „Powrót": CPSR := SPSR_irq.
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

        // Z IRQ: SP/LR usera są w szufladzie, R9 jest wspólny.
        r.set_cpsr(Mode::Irq.bits());
        assert_eq!(r.get_user(SP), 0x111);
        assert_eq!(r.get_user(LR), 0x222);
        assert_eq!(r.get_user(9), 0x999);
        r.set_user(SP, 0x333);
        assert_eq!(r.get_user(SP), 0x333);
        assert_ne!(r.sp(), 0x333, "zapis user-bank nie może ruszyć SP_irq");

        // Z FIQ: R8–R12 usera są w szufladzie.
        r.set_cpsr(Mode::Fiq.bits());
        r.set(9, 0xF9);
        assert_eq!(r.get_user(9), 0x999);
        r.set_user(9, 0x888);
        assert_eq!(r.get(9), 0xF9);

        // Powrót do User widzi zapisane wartości.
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
