//! Flaga C po mnożeniach. Dokumentacja ARM nazywa ją „bez znaczenia”, ale na prawdziwym
//! ARM7TDMI wynika z wnętrza mnożarki (kodowanie Bootha i sumator z zachowaniem przeniesień),
//! i da się ją odtworzyć co do bitu.
//!
//! Algorytm przeniesiony z NanoBoyAdvance (GPL-3.0-or-later) i przepisany na Rust; oryginał:
//!
//! Copyright (C) 2024 zaydlang, calc84maniac
//!
//! This software is provided 'as-is', without any express or implied warranty. In no event will
//! the authors be held liable for any damages arising from the use of this software.
//!
//! Permission is granted to anyone to use this software for any purpose, including commercial
//! applications, and to alter it and redistribute it freely, subject to the following
//! restrictions:
//!
//! 1. The origin of this software must not be misrepresented; you must not claim that you wrote
//!    the original software. If you use this software in a product, an acknowledgment in the
//!    product documentation would be appreciated but is not required.
//! 2. Altered source versions must be plainly marked as such, and must not be misrepresented as
//!    being the original software.
//! 3. This notice may not be removed or altered from any source distribution.

/// Znakowe rozszerzenie dolnych `32 - shift` bitów.
fn sign_extend_low(value: u32, shift: u32) -> u32 {
    ((value << shift) as i32 >> shift) as u32
}

/// Mnożenie skończone wcześniej (mnożnik nie wymagał wszystkich czterech kroków):
/// `MUL`/`MLA` oraz młodsza połowa `xMULL`/`xMLAL`.
pub(super) fn carry_early(multiplicand: u32, multiplier: u32, mut accum: u32) -> bool {
    // Ustawiony najmłodszy bit sprawia, że negacja odwraca górne bity; na C nie ma wpływu.
    let multiplicand = multiplicand | 1;
    let mut booth = sign_extend_low(multiplier, 31);
    let mut carry = multiplicand.wrapping_mul(booth);
    let mut sum = carry.wrapping_add(accum);
    let mut shift = 29;
    loop {
        // 8 bitów mnożnika = 4 kroki Bootha.
        for _ in 0..4 {
            let next_booth = sign_extend_low(multiplier, shift);
            let factor = next_booth.wrapping_sub(booth);
            booth = next_booth;
            let addend = multiplicand.wrapping_mul(factor);
            accum ^= carry ^ addend;
            sum = sum.wrapping_add(addend);
            carry = sum.wrapping_sub(accum);
            shift = shift.saturating_sub(2);
        }
        // Wcześniejsze zakończenie gwarantuje, że to nastąpi najpóźniej po trzech obiegach.
        if booth == multiplier || shift == 0 {
            break;
        }
    }
    carry >> 31 != 0
}

/// `MUL`/`MLA` z pełną liczbą kroków: C to ostatni bit kodowania Bootha.
pub(super) fn carry_full(multiplier: u32) -> bool {
    multiplier >> 30 == 2
}

/// `xMULL`/`xMLAL` z pełną liczbą kroków: liczą się trzy ostatnie kroki i starsza połowa
/// akumulatora.
pub(super) fn carry_full_long(
    multiplicand: u32,
    multiplier: u32,
    accum_hi: u32,
    signed: bool,
) -> bool {
    let (multiplicand, multiplier) = if signed {
        (
            (multiplicand as i32 >> 6) as u32,
            (multiplier as i32 >> 26) as u32,
        )
    } else {
        (multiplicand >> 6, multiplier >> 26)
    };
    let multiplicand = multiplicand | 1;

    // Stałe „magiczne” w bitach 63–60 pozwalają policzyć bit 63 w 32 bitach.
    let carry = !accum_hi & 0x2000_0000;
    let mut accum = accum_hi.wrapping_sub(0x0800_0000);

    let booth0 = sign_extend_low(multiplier, 27);
    let booth1 = sign_extend_low(multiplier, 29);
    let booth2 = sign_extend_low(multiplier, 31);
    let factor0 = multiplier.wrapping_sub(booth0);
    let factor1 = booth0.wrapping_sub(booth1);
    let factor2 = booth1.wrapping_sub(booth2);

    let mut addend = multiplicand.wrapping_mul(factor2);
    accum = accum.wrapping_sub(addend & 0x1000_0000);
    addend = multiplicand.wrapping_mul(factor1);
    accum = accum.wrapping_sub(addend & 0x4000_0000);
    let mut sum = accum.wrapping_add(addend & 0x2000_0000);
    accum = accum.wrapping_sub(carry);
    addend = multiplicand.wrapping_mul(factor0);
    sum = sum.wrapping_add(addend & 0x4000_0000);

    (sum ^ accum) >> 31 != 0
}
