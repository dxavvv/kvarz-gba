//! Rejestr stanu programu (CPSR / SPSR).

use super::mode::Mode;

/// Układ bitów: `NZCV ........ ........ IFT MMMMM`
///
/// Bity 27..8 są zarezerwowane; `Psr` przechowuje je bez zmian, a maskowanie
/// przy zapisie (MSR) należy do warstwy instrukcji.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Psr(u32);

impl Psr {
    pub const N: u32 = 1 << 31;
    pub const Z: u32 = 1 << 30;
    pub const C: u32 = 1 << 29;
    pub const V: u32 = 1 << 28;
    pub const I: u32 = 1 << 7;
    pub const F: u32 = 1 << 6;
    pub const T: u32 = 1 << 5;
    pub const MODE_MASK: u32 = 0x1F;

    pub const fn new(bits: u32) -> Self {
        Self(bits)
    }

    pub const fn bits(self) -> u32 {
        self.0
    }

    const fn get(self, mask: u32) -> bool {
        self.0 & mask != 0
    }

    fn set(&mut self, mask: u32, on: bool) {
        if on {
            self.0 |= mask;
        } else {
            self.0 &= !mask;
        }
    }

    pub const fn n(self) -> bool {
        self.get(Self::N)
    }
    pub const fn z(self) -> bool {
        self.get(Self::Z)
    }
    pub const fn c(self) -> bool {
        self.get(Self::C)
    }
    pub const fn v(self) -> bool {
        self.get(Self::V)
    }
    /// `true` = przerwania IRQ zablokowane.
    pub const fn irq_disabled(self) -> bool {
        self.get(Self::I)
    }
    /// `true` = przerwania FIQ zablokowane.
    pub const fn fiq_disabled(self) -> bool {
        self.get(Self::F)
    }
    /// `true` = stan Thumb, `false` = stan ARM.
    pub const fn thumb(self) -> bool {
        self.get(Self::T)
    }

    pub fn set_n(&mut self, on: bool) {
        self.set(Self::N, on)
    }
    pub fn set_z(&mut self, on: bool) {
        self.set(Self::Z, on)
    }
    pub fn set_c(&mut self, on: bool) {
        self.set(Self::C, on)
    }
    pub fn set_v(&mut self, on: bool) {
        self.set(Self::V, on)
    }
    pub fn set_irq_disabled(&mut self, on: bool) {
        self.set(Self::I, on)
    }
    pub fn set_fiq_disabled(&mut self, on: bool) {
        self.set(Self::F, on)
    }
    pub fn set_thumb(&mut self, on: bool) {
        self.set(Self::T, on)
    }

    /// Tryb zakodowany w bitach 4..0 (`None`, jeśli kod jest nieprawidłowy).
    pub const fn mode(self) -> Option<Mode> {
        Mode::from_bits(self.0)
    }

    pub fn set_mode_bits(&mut self, mode: Mode) {
        self.0 = (self.0 & !Self::MODE_MASK) | mode.bits();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_are_independent() {
        let mut p = Psr::default();
        p.set_n(true);
        p.set_c(true);
        assert!(p.n() && p.c());
        assert!(!p.z() && !p.v());
        assert_eq!(p.bits(), 0xA000_0000);
        p.set_n(false);
        assert_eq!(p.bits(), 0x2000_0000);
    }

    #[test]
    fn control_bits_positions() {
        let mut p = Psr::default();
        p.set_irq_disabled(true);
        p.set_fiq_disabled(true);
        p.set_thumb(true);
        assert_eq!(p.bits(), 0xE0);
        assert!(p.irq_disabled() && p.fiq_disabled() && p.thumb());
    }

    #[test]
    fn mode_bits_do_not_touch_other_bits() {
        let mut p = Psr::new(0xF000_00E0);
        p.set_mode_bits(Mode::Irq);
        assert_eq!(p.bits(), 0xF000_00F2);
        assert_eq!(p.mode(), Some(Mode::Irq));
    }

    #[test]
    fn invalid_mode_reads_as_none() {
        assert_eq!(Psr::new(0).mode(), None);
    }
}
