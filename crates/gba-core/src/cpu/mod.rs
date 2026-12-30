//! CPU ARM7TDMI: stan, potok, wyjątki. Dekodery instrukcji są w [`arm`] i [`thumb`].
//!
//! ## Model potoku
//!
//! Utrzymujemy niezmiennik: na początku `step` rejestr R15 = `A + 8` (ARM) lub
//! `A + 4` (Thumb), gdzie `A` to adres wykonywanej instrukcji, a `pipe[0]` to jej
//! opcode, `pipe[1]` – opcode następnej. Dzięki temu odczyt R15 w instrukcji daje
//! dokładnie wartość znaną ze sprzętu, bez żadnych poprawek. Zapis do PC
//! (skok) czyści potok i dociąga dwa nowe opcody ([`Cpu::write_pc`]).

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

/// Adres początku ROM-u kartridża (Wait State 0) – punkt wejścia po BIOS-ie.
pub const ROM_ENTRY: u32 = 0x0800_0000;

// Wektory wyjątków.
const VEC_RESET: u32 = 0x00;
const VEC_UNDEF: u32 = 0x04;
const VEC_SWI: u32 = 0x08;
const VEC_IRQ: u32 = 0x18;

#[derive(Clone, Debug)]
pub struct Cpu {
    pub regs: Registers,
    /// Opcody w potoku: [0] = wykonywany teraz, [1] = następny.
    pipe: [u32; 2],
    /// Ustawiane przez `write_pc` – wtedy `step` nie dociąga kolejnego opcodu.
    pub(crate) flushed: bool,
    /// `true` = SWI obsługuje [`bios`] w Rust (HLE) zamiast realnego BIOS-u.
    pub hle_bios: bool,
    /// Ustawiane przez HLE `IntrWait`, gdy SWI jest wykonywane ponownie po
    /// przebudzeniu (żeby nie zdyskardować flag drugi raz).
    pub(crate) swi_retry: bool,
}

impl Default for Cpu {
    fn default() -> Self {
        Self::new()
    }
}

impl Cpu {
    /// CPU w stanie po resecie sprzętowym (uruchamia BIOS od 0x0000_0000).
    /// Potok jest pusty: przed pierwszym `step` wywołaj [`Cpu::reset_pipeline`].
    pub fn new() -> Self {
        Self {
            regs: Registers::new(),
            pipe: [0; 2],
            flushed: false,
            hle_bios: false,
            swi_retry: false,
        }
    }

    /// Stan, w jakim BIOS zostawia procesor tuż przed skokiem do ROM-u
    /// (pominięcie animacji startowej). Wartości za GBATEK, „BIOS Memory Map"
    /// / „GBA Reset": SP_svc=0x03007FE0, SP_irq=0x03007FA0, SP_usr=0x03007F00.
    pub fn skip_bios(&mut self) {
        let r = &mut self.regs;
        r.set_cpsr(Mode::Irq.bits() | Psr::I | Psr::F);
        r.set(SP, 0x0300_7FA0);
        r.set_cpsr(Mode::Supervisor.bits() | Psr::I | Psr::F);
        r.set(SP, 0x0300_7FE0);
        // BIOS kończy w trybie System z wyzerowanymi flagami I/F.
        r.set_cpsr(Mode::System.bits());
        r.set(SP, 0x0300_7F00);
        r.set_pc(ROM_ENTRY);
    }

    /// Dociąga potok od bieżącej wartości PC (traktowanej jako adres docelowy).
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

    /// Zapis do PC (skok): wyrównuje adres do stanu ARM/Thumb i czyści potok.
    pub(crate) fn write_pc<B: Bus>(&mut self, bus: &mut B, target: u32) {
        self.regs.set_pc(target);
        self.reset_pipeline(bus);
        self.flushed = true;
    }

    /// Adres następnej instrukcji do wykonania (zgodnie z niezmiennikiem potoku).
    pub fn next_instruction_addr(&self) -> u32 {
        self.regs
            .pc()
            .wrapping_sub(if self.regs.thumb() { 4 } else { 8 })
    }

    /// Wykonuje jedną instrukcję (lub wchodzi w przerwanie IRQ).
    ///
    /// Uwaga: instrukcja zmieniająca stan ARM/Thumb przez `MSR` nie opróżnia potoku
    /// (tak jak na sprzęcie); przełączenie następuje tylko przez `BX`/powrót z wyjątku.
    pub fn step<B: Bus>(&mut self, bus: &mut B) {
        if bus.irq_pending() && !self.regs.cpsr().irq_disabled() {
            self.enter_irq(bus);
            return;
        }

        // Opcod A+8 (ARM) / A+4 (Thumb) pobieramy jeszcze PRZED wykonaniem instrukcji,
        // tak jak sprzęt robi to w fazie execute. Dzięki temu zapis do pamięci tuż
        // przed PC nie zmienia już pobranych instrukcji (jsmolka nes, test 1).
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

    // ---- wyjątki --------------------------------------------------------

    /// Wejście w wyjątek: SPSR_nowy := CPSR, zmiana trybu, I=1, T=0, LR, skok pod wektor.
    fn enter_exception<B: Bus>(&mut self, bus: &mut B, mode: Mode, vector: u32, lr: u32) {
        let old = self.regs.cpsr().bits();
        let new = (old & !(Psr::MODE_MASK | Psr::T)) | mode.bits() | Psr::I;
        self.regs.set_cpsr(new);
        self.regs.set_spsr(old);
        self.regs.set(LR, lr);
        self.write_pc(bus, vector);
    }

    fn enter_irq<B: Bus>(&mut self, bus: &mut B) {
        // Wejście w przerwanie trwa 2S+1N (ARM7TDMI): zanim potok się przeładuje, CPU pobiera
        // jeszcze jeden opcod spod starego PC i go porzuca. (SWI ma to „za darmo”, bo pobiera
        // w ramach własnej instrukcji.)
        let pc = self.regs.pc();
        if self.regs.thumb() {
            bus.fetch16(pc);
        } else {
            bus.fetch32(pc);
        }
        // LR = adres następnej instrukcji + 4 (handler wraca przez SUBS PC, LR, #4).
        let lr = self.next_instruction_addr().wrapping_add(4);
        self.enter_exception(bus, Mode::Irq, VEC_IRQ, lr);
    }

    /// Instrukcja niezdefiniowana (w tym koprocesory – GBA ich nie ma).
    fn enter_undefined<B: Bus>(&mut self, bus: &mut B) {
        let lr = self.next_instruction_addr().wrapping_add(self.instr_size());
        self.enter_exception(bus, Mode::Undefined, VEC_UNDEF, lr);
    }

    /// SWI: HLE albo prawdziwy wyjątek. `num` to numer funkcji BIOS-u.
    fn software_interrupt<B: Bus>(&mut self, bus: &mut B, num: u8) {
        if self.hle_bios {
            bios::hle_swi(self, bus, num);
        } else {
            let lr = self.next_instruction_addr().wrapping_add(self.instr_size());
            self.enter_exception(bus, Mode::Supervisor, VEC_SWI, lr);
        }
    }

    /// Reset sprzętowy (wektor 0, tryb SVC) – używane po `SoftReset`.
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
            _ => false, // 0xF: „never" na ARM7TDMI
        }
    }

    #[inline]
    fn set_nz(&mut self, value: u32) {
        let mut p = self.regs.cpsr();
        p.set_n(value >> 31 != 0);
        p.set_z(value == 0);
        self.regs.set_cpsr_flags(p);
    }

    // ---- dostęp do pamięci z semantyką ARM7 -----------------------------

    /// LDR: niewyrównany odczyt jest rotowany tak, by bajt z adresu trafił na dół.
    #[inline]
    fn load32<B: Bus>(bus: &mut B, addr: u32) -> u32 {
        bus.read32(addr).rotate_right((addr & 3) * 8)
    }

    /// LDRH: niewyrównany odczyt jest rotowany o 8 bitów.
    #[inline]
    fn load16<B: Bus>(bus: &mut B, addr: u32) -> u32 {
        let v = bus.read16(addr) as u32;
        if addr & 1 != 0 { v.rotate_right(8) } else { v }
    }

    /// LDRSH: pod niewyrównanym adresem zachowuje się jak LDRSB.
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

    /// Ładuje program ARM pod adres 0 i uruchamia `n` instrukcji.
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

    /// Jak `run_arm`, ale w stanie Thumb.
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
        // mov r0, pc   (przy adresie 0 -> r0 = 8)
        let (cpu, _) = run_arm(&[0xE1A0_000F], 1);
        assert_eq!(cpu.regs.get(0), 8);
        assert_eq!(cpu.regs.pc(), 12); // następna instrukcja (4) + 8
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
        // 0xE7F000F0 = klasyczna instrukcja nieokreślona (bity 27-25 = 011, bit 4 = 1)
        let (cpu, _) = run_arm(&[0xE7F0_00F0], 1);
        assert_eq!(cpu.regs.mode(), Mode::Undefined);
        assert_eq!(cpu.regs.lr(), 4);
        assert!(cpu.regs.cpsr().irq_disabled());
        assert_eq!(cpu.regs.spsr().bits() & 0x1F, Mode::System.bits());
    }
}
