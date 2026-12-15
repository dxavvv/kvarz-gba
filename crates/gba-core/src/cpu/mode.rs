//! Tryby pracy ARM7TDMI i grupy (banki) rejestrów.

/// Tryb pracy procesora (bity 4..0 CPSR).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Mode {
    User = 0x10,
    Fiq = 0x11,
    Irq = 0x12,
    Supervisor = 0x13,
    Abort = 0x17,
    Undefined = 0x1B,
    System = 0x1F,
}

impl Mode {
    /// Dekoduje 5 młodszych bitów PSR. `None` dla nieprawidłowych kodów.
    ///
    /// Na prawdziwym sprzęcie zapis nieprawidłowego trybu daje zachowanie
    /// nieokreślone; rdzeń zamiast tego zignoruje taki zapis (patrz
    /// `Registers::set_cpsr`) – żaden znany ROM nie polega na tym.
    pub const fn from_bits(bits: u32) -> Option<Mode> {
        match bits & 0x1F {
            0x10 => Some(Mode::User),
            0x11 => Some(Mode::Fiq),
            0x12 => Some(Mode::Irq),
            0x13 => Some(Mode::Supervisor),
            0x17 => Some(Mode::Abort),
            0x1B => Some(Mode::Undefined),
            0x1F => Some(Mode::System),
            _ => None,
        }
    }

    pub const fn bits(self) -> u32 {
        self as u32
    }

    /// Bank rejestrów R13/R14 (i SPSR), z którego korzysta ten tryb.
    pub const fn bank(self) -> Bank {
        match self {
            Mode::User | Mode::System => Bank::User,
            Mode::Fiq => Bank::Fiq,
            Mode::Irq => Bank::Irq,
            Mode::Supervisor => Bank::Supervisor,
            Mode::Abort => Bank::Abort,
            Mode::Undefined => Bank::Undefined,
        }
    }

    /// Tylko tryby wyjątków mają SPSR; User i System nie.
    pub const fn has_spsr(self) -> bool {
        !matches!(self, Mode::User | Mode::System)
    }

    /// Czy tryb jest uprzywilejowany (może zmieniać bity kontrolne CPSR).
    pub const fn is_privileged(self) -> bool {
        !matches!(self, Mode::User)
    }
}

/// Grupa zbankowanych rejestrów. User i System współdzielą jedną grupę.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Bank {
    User = 0,
    Fiq = 1,
    Irq = 2,
    Supervisor = 3,
    Abort = 4,
    Undefined = 5,
}

impl Bank {
    pub const COUNT: usize = 6;

    pub const fn index(self) -> usize {
        self as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Mode; 7] = [
        Mode::User,
        Mode::Fiq,
        Mode::Irq,
        Mode::Supervisor,
        Mode::Abort,
        Mode::Undefined,
        Mode::System,
    ];

    #[test]
    fn bits_roundtrip() {
        for m in ALL {
            assert_eq!(Mode::from_bits(m.bits()), Some(m));
        }
    }

    #[test]
    fn from_bits_ignores_upper_bits_and_rejects_invalid() {
        assert_eq!(Mode::from_bits(0xFFFF_FF13), Some(Mode::Supervisor));
        for bad in [0x00, 0x0F, 0x14, 0x15, 0x16, 0x18, 0x1A, 0x1C, 0x1E] {
            assert_eq!(Mode::from_bits(bad), None, "{bad:#x}");
        }
    }

    #[test]
    fn user_and_system_share_a_bank() {
        assert_eq!(Mode::User.bank(), Mode::System.bank());
        assert_ne!(Mode::Irq.bank(), Mode::Supervisor.bank());
    }

    #[test]
    fn spsr_only_in_exception_modes() {
        assert!(!Mode::User.has_spsr());
        assert!(!Mode::System.has_spsr());
        for m in [
            Mode::Fiq,
            Mode::Irq,
            Mode::Supervisor,
            Mode::Abort,
            Mode::Undefined,
        ] {
            assert!(m.has_spsr());
        }
    }
}
