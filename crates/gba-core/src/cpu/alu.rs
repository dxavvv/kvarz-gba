//! Pure arithmetic functions and the barrel shifter (no access to the CPU state).

/// `a + b + carry` with flags. Returns `(result, C, V)`.
#[inline]
pub fn add_with_carry(a: u32, b: u32, carry: bool) -> (u32, bool, bool) {
    let sum = a as u64 + b as u64 + carry as u64;
    let res = sum as u32;
    let c = sum > 0xFFFF_FFFF;
    let v = (!(a ^ b) & (a ^ res)) >> 31 != 0;
    (res, c, v)
}

/// `a - b` as `a + !b + 1` (C = no borrow).
#[inline]
pub fn sub_with_flags(a: u32, b: u32) -> (u32, bool, bool) {
    add_with_carry(a, !b, true)
}

/// `a - b - !carry` (SBC) as `a + !b + carry`.
#[inline]
pub fn sbc_with_flags(a: u32, b: u32, carry: bool) -> (u32, bool, bool) {
    add_with_carry(a, !b, carry)
}

/// LSL. `amount` comes from a register (0..=255) or from an immediate field.
/// Returns `(result, new C)`.
#[inline]
pub fn lsl(value: u32, amount: u32, carry: bool) -> (u32, bool) {
    match amount {
        0 => (value, carry),
        1..=31 => (value << amount, (value >> (32 - amount)) & 1 != 0),
        32 => (0, value & 1 != 0),
        _ => (0, false),
    }
}

#[inline]
pub fn lsr(value: u32, amount: u32, carry: bool) -> (u32, bool) {
    match amount {
        0 => (value, carry),
        1..=31 => (value >> amount, (value >> (amount - 1)) & 1 != 0),
        32 => (0, value >> 31 != 0),
        _ => (0, false),
    }
}

#[inline]
pub fn asr(value: u32, amount: u32, carry: bool) -> (u32, bool) {
    match amount {
        0 => (value, carry),
        1..=31 => (
            ((value as i32) >> amount) as u32,
            (value >> (amount - 1)) & 1 != 0,
        ),
        _ => {
            let sign = value >> 31 != 0;
            (if sign { 0xFFFF_FFFF } else { 0 }, sign)
        }
    }
}

#[inline]
pub fn ror(value: u32, amount: u32, carry: bool) -> (u32, bool) {
    if amount == 0 {
        return (value, carry);
    }
    let a = amount & 31;
    if a == 0 {
        (value, value >> 31 != 0)
    } else {
        (value.rotate_right(a), (value >> (a - 1)) & 1 != 0)
    }
}

/// RRX: rotation by 1 through the C flag.
#[inline]
pub fn rrx(value: u32, carry: bool) -> (u32, bool) {
    (((carry as u32) << 31) | (value >> 1), value & 1 != 0)
}

/// Shift encoded in an ARM instruction with an **immediate** amount (bits 11..7).
/// Fields equal to 0 have exceptions: LSR/ASR #0 = #32, ROR #0 = RRX.
pub fn shift_imm(kind: u32, value: u32, amount: u32, carry: bool) -> (u32, bool) {
    match kind & 3 {
        0 => lsl(value, amount, carry),
        1 => lsr(value, if amount == 0 { 32 } else { amount }, carry),
        2 => asr(value, if amount == 0 { 32 } else { amount }, carry),
        _ => {
            if amount == 0 {
                rrx(value, carry)
            } else {
                ror(value, amount, carry)
            }
        }
    }
}

/// Shift by a register amount (only the low 8 bits; 0 = unchanged).
pub fn shift_reg(kind: u32, value: u32, amount: u32, carry: bool) -> (u32, bool) {
    let amount = amount & 0xFF;
    match kind & 3 {
        0 => lsl(value, amount, carry),
        1 => lsr(value, amount, carry),
        2 => asr(value, amount, carry),
        _ => ror(value, amount, carry),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_flags() {
        assert_eq!(add_with_carry(0xFFFF_FFFF, 1, false), (0, true, false));
        assert_eq!(
            add_with_carry(0x7FFF_FFFF, 1, false),
            (0x8000_0000, false, true)
        );
        assert_eq!(add_with_carry(1, 2, true), (4, false, false));
    }

    #[test]
    fn sub_flags_carry_means_no_borrow() {
        assert_eq!(sub_with_flags(5, 3), (2, true, false));
        assert_eq!(sub_with_flags(3, 5), (0xFFFF_FFFE, false, false));
        assert_eq!(sub_with_flags(0x8000_0000, 1), (0x7FFF_FFFF, true, true));
        assert_eq!(sbc_with_flags(5, 3, false), (1, true, false));
    }

    #[test]
    fn lsl_edge_cases() {
        assert_eq!(lsl(1, 0, true), (1, true));
        assert_eq!(lsl(0x8000_0001, 1, false), (2, true));
        assert_eq!(lsl(3, 32, false), (0, true));
        assert_eq!(lsl(3, 33, true), (0, false));
    }

    #[test]
    fn lsr_asr_edge_cases() {
        assert_eq!(lsr(0x8000_0000, 32, false), (0, true));
        assert_eq!(lsr(0x8000_0000, 40, true), (0, false));
        assert_eq!(asr(0x8000_0000, 31, false), (0xFFFF_FFFF, false));
        assert_eq!(asr(0x8000_0000, 99, false), (0xFFFF_FFFF, true));
        assert_eq!(asr(0x4000_0000, 99, true), (0, false));
    }

    #[test]
    fn ror_and_rrx() {
        assert_eq!(ror(0x0000_0001, 1, false), (0x8000_0000, true));
        assert_eq!(ror(0x8000_0000, 32, false), (0x8000_0000, true));
        assert_eq!(ror(0x8000_0000, 64, false), (0x8000_0000, true));
        assert_eq!(rrx(3, true), (0x8000_0001, true));
    }

    #[test]
    fn immediate_shift_zero_special_cases() {
        assert_eq!(shift_imm(1, 0x8000_0000, 0, false), (0, true)); // LSR #32
        assert_eq!(shift_imm(2, 0x8000_0000, 0, false), (0xFFFF_FFFF, true)); // ASR #32
        assert_eq!(shift_imm(3, 2, 0, true), (0x8000_0001, false)); // RRX
        assert_eq!(shift_imm(0, 5, 0, true), (5, true)); // LSL #0
    }
}
