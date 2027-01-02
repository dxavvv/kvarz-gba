//! Replacement BIOS: SWI functions implemented in Rust (HLE) and a minimal
//! BIOS image with the IRQ vector.
//!
//! The original BIOS is protected by copyright and is not included.
//! Games need it only for (a) `SWI` calls and (b) the interrupt dispatcher
//! at address 0x18, which jumps through `[0x03007FFC]`. We emulate both;
//! the user can also supply their own BIOS file (HLE is then turned off).

use crate::bus::Bus;
use crate::cpu::Cpu;

const IO: u32 = 0x0400_0000;
const REG_IME: u32 = IO + 0x208;
const REG_HALTCNT: u32 = IO + 0x301;
/// Interrupt flags "checked" by IntrWait; the game's handler ORs bits in here.
const BIOS_IF_FLAGS: u32 = 0x0300_7FF8;

/// BIOS image (16 KiB) with the vectors and an IRQ dispatcher identical to the original.
pub fn stub_bios() -> Vec<u8> {
    let mut bios = vec![0u8; 0x4000];
    let mut put = |addr: usize, words: &[u32]| {
        for (i, w) in words.iter().enumerate() {
            bios[addr + i * 4..addr + i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
    };
    put(0x04, &[0xE1B0_F00E]); // undefined: movs pc, lr
    put(0x08, &[0xE1B0_F00E]); // SWI:       movs pc, lr (used only without HLE)
    put(0x18, &[0xEA00_0042]); // IRQ: b 0x128
    put(
        0x128,
        &[
            0xE92D_500F, // stmfd sp!, {r0-r3, r12, lr}
            0xE3A0_0301, // mov   r0, #0x04000000
            0xE28F_E000, // add   lr, pc, #0
            0xE510_F004, // ldr   pc, [r0, #-4]     ; [0x03FFFFFC] = the game's handler
            0xE8BD_500F, // ldmfd sp!, {r0-r3, r12, lr}
            0xE25E_F004, // subs  pc, lr, #4
            // Beginning of the original SWI handler: on return from an IRQ the pipeline has already fetched
            // the opcode at 0x144, and games (jsmolka bios, test 4) can read it.
            0xE92D_5800, // stmfd sp!, {r11, r12, lr}
            0xE55E_C002, // ldrb  r12, [lr, #-2]
        ],
    );
    bios
}

/// HLE entry point: called by the CPU instead of the SWI exception.
/// Approximate cost (cycles) of entering the real BIOS through SWI and leaving it: the jump to the
/// vector, the dispatcher, the function table, the prologue, then the epilogue and the return. The values
/// were chosen so that `CpuSet` to HALTCNT has the same timing as on hardware (nba hw-test: haltcnt, from
/// ROM and from IWRAM). Entry also includes reading the function number from the calling code, whose time
/// depends on where that code lies (usually 5 cycles for a call from ROM).
const SWI_ENTRY_CYCLES: u32 = 58;
const SWI_EXIT_CYCLES: u32 = 46;
/// The return from `CpuFastSet`, which has less to clean up (mGBA suite: timing, CpuSet).
const FAST_SET_EXIT_CYCLES: u32 = 32;
/// `Halt`/`Stop` is a single write and `bx lr`, so the return after waking up is shorter than after
/// functions with loops (mGBA suite: SIO timing).
const HALT_EXIT_CYCLES: u32 = 26;
/// Return from `IntrWait`, calibrated by how soon the game goes on after waking up
/// (mGBA suite: timers with a prescaler then start in the same phase as on hardware).
const INTR_WAIT_EXIT_CYCLES: u32 = 39;

/// Fixed part of the cost of the maths functions (entry and exit together); the rest depends on the
/// arguments (mGBA suite: timing, BIOS Division/Sqrt/ArcTan). Without reading the function number,
/// as in `SWI_ENTRY_CYCLES`.
const MATH_SWI_CYCLES: u32 = 42;

/// Cycles spent in `Div`, `Sqrt`, `ArcTan` and `ArcTan2` apart from entry and exit; `None` for the
/// other functions. The timing model (including the cycle counts in
/// `bios_sqrt` and `arctan`) is ported from mGBA, `src/gba/bios.c`: © 2013–2015 Jeffrey Pfau, MPL-2.0.
fn math_cycles(num: u8, r0: u32, r1: u32) -> Option<u32> {
    match num {
        0x06 => Some(div_cycles(r0 as i32, r1 as i32)),
        0x07 => Some(div_cycles(r1 as i32, r0 as i32)),
        0x08 => Some(bios_sqrt(r0).1),
        0x09 => Some(arctan(r0 as i32).cycles),
        // On the axes the BIOS does not compute the polynomial.
        0x0A => Some(arctan2(r0 as i32, r1 as i32).1.map_or(11, |t| t.cycles)),
        _ => None,
    }
}

pub fn hle_swi<B: Bus>(cpu: &mut Cpu, bus: &mut B, num: u8) {
    let intr = matches!(num, 0x04 | 0x05);
    // After an interrupt our `IntrWait` is executed again, but on hardware it is just another
    // turn of a loop inside the BIOS: no second entry through SWI (mGBA suite: timer count-up).
    // Done before the function runs, because the function overwrites the argument registers.
    let math = math_cycles(num, cpu.regs.get(0), cpu.regs.get(1));
    if !(intr && cpu.swi_retry) {
        // The BIOS dispatcher reads the function number from `lr - 2`, that is, from the SWI instruction.
        let number_addr = cpu
            .next_instruction_addr()
            .wrapping_add(if cpu.regs.thumb() { 0 } else { 2 });
        bus.read8(number_addr);
        match math {
            // Separately, so that a waiting DMA starts at the beginning and does not swallow a long computation.
            Some(cycles) => {
                bus.idle(MATH_SWI_CYCLES);
                bus.idle(cycles);
            }
            None => bus.idle(SWI_ENTRY_CYCLES),
        }
    }
    // After a real SWI the last BIOS opcode fetched is the one at 0x188+8
    // (`mov r2, #4`); reading the BIOS from a game returns exactly that (jsmolka bios, test 2).
    bus.set_bios_latch(0xE3A0_2004);
    match num {
        0x00 => soft_reset(cpu, bus),
        0x01 => register_ram_reset(cpu, bus),
        0x02 => bus.write8(REG_HALTCNT, 0),
        0x03 => bus.write8(REG_HALTCNT, 0x80),
        0x04 => intr_wait(cpu, bus, cpu.regs.get(0) != 0, cpu.regs.get(1) as u16),
        0x05 => intr_wait(cpu, bus, true, 1),
        0x06 => div(cpu, cpu.regs.get(0) as i32, cpu.regs.get(1) as i32),
        0x07 => div(cpu, cpu.regs.get(1) as i32, cpu.regs.get(0) as i32),
        0x08 => cpu.regs.set(0, bios_sqrt(cpu.regs.get(0)).0),
        0x09 => {
            // The real BIOS leaves intermediate values of the polynomial in r1 and r3.
            let t = arctan(cpu.regs.get(0) as i32);
            cpu.regs.set(0, t.angle as u32);
            cpu.regs.set(1, t.a as u32);
            cpu.regs.set(3, t.b as u32);
        }
        0x0A => {
            let (angle, t) = arctan2(cpu.regs.get(0) as i32, cpu.regs.get(1) as i32);
            cpu.regs.set(0, angle as u16 as u32);
            if let Some(t) = t {
                cpu.regs.set(1, t.a as u32);
            }
            cpu.regs.set(3, 0x170); // constant from the real BIOS
        }
        0x0B => cpu_set(cpu, bus),
        0x0C => cpu_fast_set(cpu, bus),
        0x0D => cpu.regs.set(0, 0xBAAE_187F),
        0x0E => bg_affine_set(cpu, bus),
        0x0F => obj_affine_set(cpu, bus),
        0x10 => bit_unpack(cpu, bus),
        0x11 => lz77(cpu, bus, false),
        0x12 => lz77(cpu, bus, true),
        0x13 => huffman(cpu, bus),
        0x14 => rl_uncomp(cpu, bus, false),
        0x15 => rl_uncomp(cpu, bus, true),
        0x16 => diff_unfilter(cpu, bus, false, false),
        0x17 => diff_unfilter(cpu, bus, true, false),
        0x18 => diff_unfilter(cpu, bus, true, true),
        0x19 => sound_bias(bus, cpu.regs.get(0) != 0),
        0x1F => {
            // MidiKey2Freq(wave, key, fine): sample frequency for the given MIDI note.
            // The real BIOS uses integer tables; the floating-point result
            // may differ by one unit in the lowest bit.
            let base = bus.read32(cpu.regs.get(0).wrapping_add(4)) as f64;
            let (key, fine) = (cpu.regs.get(1) as u8 as f64, cpu.regs.get(2) as u8 as f64);
            cpu.regs.set(
                0,
                (base / ((180.0 - key - fine / 256.0) / 12.0).exp2()) as u32,
            );
        }
        0x27 => bus.write8(REG_HALTCNT, cpu.regs.get(2) as u8), // CustomHalt
        _ => {} // BIOS sound driver (0x1A+) and other rare functions: no-op
    }
    // A waiting `IntrWait` has not left the BIOS yet, so it pays for the exit only at the end.
    if !(intr && cpu.swi_retry) {
        bus.bios_exit_cost(match num {
            0x02 | 0x03 => HALT_EXIT_CYCLES,
            0x0C => FAST_SET_EXIT_CYCLES,
            0x04 | 0x05 => INTR_WAIT_EXIT_CYCLES,
            _ if math.is_some() => 0, // charged in full on entry
            _ => SWI_EXIT_CYCLES,
        });
    }
    // The real BIOS returns from SWI with `movs pc, lr`, so it flushes the pipeline and fetches again
    // two opcodes from the return address (which costs time, especially in ROM).
    if !cpu.flushed {
        // While a SWI is executing, `next_instruction_addr` points at the SWI instruction itself.
        let ret = cpu
            .next_instruction_addr()
            .wrapping_add(if cpu.regs.thumb() { 2 } else { 4 });
        cpu.write_pc(bus, ret);
    }
}

// ---- reset ---------------------------------------------------------------

fn soft_reset<B: Bus>(cpu: &mut Cpu, bus: &mut B) {
    let to_ewram = bus.read8(0x0300_7FFA) != 0;
    for a in (0x0300_7E00..0x0300_8000).step_by(4) {
        bus.write32(a, 0);
    }
    let hle = cpu.hle_bios;
    *cpu = Cpu::new();
    cpu.hle_bios = hle;
    cpu.skip_bios();
    cpu.write_pc(bus, if to_ewram { 0x0200_0000 } else { 0x0800_0000 });
}

fn register_ram_reset<B: Bus>(cpu: &mut Cpu, bus: &mut B) {
    let flags = cpu.regs.get(0);
    let clear = |bus: &mut B, base: u32, len: u32| {
        for a in (base..base + len).step_by(4) {
            bus.write32(a, 0);
        }
    };
    if flags & 0x01 != 0 {
        clear(bus, 0x0200_0000, 0x4_0000);
    }
    if flags & 0x02 != 0 {
        clear(bus, 0x0300_0000, 0x7E00);
    }
    if flags & 0x04 != 0 {
        clear(bus, 0x0500_0000, 0x400);
    }
    if flags & 0x08 != 0 {
        clear(bus, 0x0600_0000, 0x1_8000);
    }
    if flags & 0x10 != 0 {
        clear(bus, 0x0700_0000, 0x400);
    }
    if flags & 0x80 != 0 {
        clear(bus, IO + 0x04, 0x54); // video registers (except DISPCNT)
        // The real BIOS leaves the BG2/BG3 affine matrices as identity (PA = PD = 0x100); games
        // (e.g. Pokémon FireRed in the Oak scene) rely on it and never set them.
        for reg in [0x20, 0x26, 0x30, 0x36] {
            bus.write16(IO + reg, 0x0100);
        }
        clear(bus, IO + 0xB0, 0x30); // DMA
        clear(bus, IO + 0x100, 0x10); // timers
        bus.write16(IO, 0x0080); // forced blank: this is how the BIOS leaves it
    }
}

// ---- sound -----------------------------------------------------------------

/// SWI 0x19 `SoundBias`: sets the DC level of the sound output (bits 1–9 of SOUNDBIAS) to 0x200
/// or 0. The real BIOS changes it gradually to avoid a pop; we jump at once,
/// because the APU filters out the DC component anyway.
fn sound_bias<B: Bus>(bus: &mut B, high: bool) {
    let reg = bus.read16(IO + 0x88);
    let bias = if high { 0x200 } else { 0 };
    bus.write16(IO + 0x88, (reg & !0x3FE) | bias);
}

// ---- waiting for interrupts ------------------------------------------------

/// `IntrWait`/`VBlankIntrWait`. If the requested interrupt has not arrived yet,
/// we put the CPU to sleep and **move PC back to the SWI**: once the IRQ is handled, the instruction
/// runs again and checks the flags again (like the loop in the real BIOS).
fn intr_wait<B: Bus>(cpu: &mut Cpu, bus: &mut B, discard: bool, mask: u16) {
    let retry = std::mem::take(&mut cpu.swi_retry);
    let mut flags = bus.read16(BIOS_IF_FLAGS);
    if discard && !retry {
        flags &= !mask;
        bus.write16(BIOS_IF_FLAGS, flags);
    }
    if flags & mask != 0 {
        bus.write16(BIOS_IF_FLAGS, flags & !mask);
        return;
    }
    bus.write16(REG_IME, 1);
    bus.write8(REG_HALTCNT, 0);
    cpu.swi_retry = true;
    // PC points at A+8 (ARM) / A+4 (Thumb), where A is the address of the SWI.
    let swi_addr = cpu
        .regs
        .pc()
        .wrapping_sub(if cpu.regs.thumb() { 4 } else { 8 });
    cpu.write_pc(bus, swi_addr);
}

// ---- maths -------------------------------------------------------------------

fn div(cpu: &mut Cpu, num: i32, den: i32) {
    let (q, r) = if den == 0 {
        // On hardware the BIOS gets stuck in a loop; we return values as for division by ~0.
        (if num < 0 { -1 } else { 1 }, num)
    } else {
        (num.wrapping_div(den), num.wrapping_rem(den))
    };
    cpu.regs.set(0, q as u32);
    cpu.regs.set(1, r as u32);
    cpu.regs.set(3, (q as i64).unsigned_abs() as u32);
}

/// The division loop of the BIOS makes one turn per bit of the quotient (it works on absolute values).
fn div_cycles(num: i32, den: i32) -> u32 {
    let loops =
        den.unsigned_abs().leading_zeros() as i32 - num.unsigned_abs().leading_zeros() as i32;
    11 + 13 * loops.max(1) as u32
}

/// Integer square root by Newton's method, as in the BIOS: (result, cycles). The time depends on
/// the number of iterations and the length of the divisions inside, so it is counted along the way.
fn bios_sqrt(x: u32) -> (u32, u32) {
    if x == 0 {
        return (0, 53);
    }
    let mut cycles = 15;
    // First approximation: a power of two near the root.
    let (mut upper, mut bound) = (x, 1u32);
    while bound < upper {
        upper >>= 1;
        bound <<= 1;
        cycles += 6;
    }
    loop {
        cycles += 6;
        // `x / bound` by long division: first align the divisor, then the bits of the quotient.
        let (mut rest, mut quotient, mut shifted) = (x, 0u32, bound);
        loop {
            cycles += 5;
            let before = shifted;
            if shifted <= rest >> 1 {
                shifted <<= 1;
            }
            if before >= rest >> 1 {
                break;
            }
        }
        loop {
            cycles += 8;
            quotient <<= 1;
            if rest >= shifted {
                quotient += 1;
                rest -= shifted;
            }
            if shifted == bound {
                break;
            }
            shifted >>= 1;
        }
        let next = (bound + quotient) >> 1;
        if next >= bound {
            return (bound, cycles);
        }
        bound = next;
    }
}

/// The result of `ArcTan` together with what the BIOS leaves in registers along the way.
#[derive(Debug, PartialEq)]
struct Atan {
    angle: i32,
    /// `-(tan²)` in 1.14 (goes to r1).
    a: i32,
    /// Value of the polynomial before the last multiplication (goes to r3).
    b: i32,
    /// Computing time: the BIOS multiplications take longer the wider the numbers are.
    cycles: u32,
}

/// Polynomial approximation from the original BIOS (input: tan in 1.14).
fn arctan(i: i32) -> Atan {
    // All multiplications wrap like 32-bit registers, so input outside
    // ±0x4000 also gives a deterministic result (jsmolka/Peter Lemon test such input).
    let mut cycles = 37;
    let mut mul = |x: i32, y: i32| {
        let product = x.wrapping_mul(y);
        cycles += Cpu::mul_cycles(product as u32, true);
        product
    };
    let a = (mul(i, i) >> 14).wrapping_neg();
    let mut b = (mul(0xA9, a) >> 14).wrapping_add(0x390);
    for c in [0x91C, 0xFB6, 0x16AA, 0x2081, 0x3651, 0xA2F9] {
        b = (mul(b, a) >> 14).wrapping_add(c);
    }
    Atan {
        angle: i.wrapping_mul(b) >> 16,
        a,
        b,
        cycles,
    }
}

/// Angle of the vector (x, y) and the `ArcTan` computed on the way (`None`: for vectors on the axes the
/// BIOS does not compute the polynomial, so it does not touch r1 either).
fn arctan2(x: i32, y: i32) -> (i32, Option<Atan>) {
    if y == 0 {
        return (if x >= 0 { 0 } else { 0x8000 }, None);
    }
    if x == 0 {
        return (if y >= 0 { 0x4000 } else { 0xC000 }, None);
    }
    // Each of the eight octants has a base angle and a choice between y/x and (negated) x/y.
    let (base, steep) = if y >= 0 {
        if x >= 0 && x >= y {
            (0, false)
        } else if x < 0 && x.wrapping_neg() >= y {
            (0x8000, false)
        } else {
            (0x4000, true)
        }
    } else if x <= 0 && x.wrapping_neg() > y.wrapping_neg() {
        (0x8000, false)
    } else if x > 0 && x >= y.wrapping_neg() {
        (0x10000, false)
    } else {
        (0xC000, true)
    };
    let (num, den) = if steep { (x, y) } else { (y, x) };
    let t = arctan((num << 14).wrapping_div(den));
    let angle = if steep {
        base - t.angle
    } else {
        base + t.angle
    };
    (angle, Some(t))
}

// ---- copying -------------------------------------------------------------------

/// The real BIOS cannot be read: `CpuSet`/`CpuFastSet` do nothing when the beginning
/// or end of the source lies below 0x02000000 (also in mirrors of that area).
fn source_rejected(src: u32, bytes: u32) -> bool {
    src & 0x0E00_0000 == 0 || src.wrapping_add(bytes) & 0x0E00_0000 == 0
}

// The addresses are deliberately not aligned: the BIOS does not do it either. 16/32-bit memories ignore
// the low bits themselves, while SRAM (8-bit) sees them, so the difference is observable (mGBA suite: Memory).

fn cpu_set<B: Bus>(cpu: &mut Cpu, bus: &mut B) {
    let mut src = cpu.regs.get(0);
    let mut dst = cpu.regs.get(1);
    let ctl = cpu.regs.get(2);
    let count = ctl & 0x1F_FFFF;
    let fill = ctl & (1 << 24) != 0;
    let size = if ctl & (1 << 26) != 0 { 4 } else { 2 };
    if source_rejected(src, count.wrapping_mul(size)) {
        return;
    }
    // The BIOS reads halfwords with `ldrh`, which rotates the result by 8 bits at an odd address.
    let read = |bus: &mut B, addr: u32| {
        if size == 4 {
            bus.read32(addr)
        } else {
            u32::from(bus.read16(addr)).rotate_right((addr & 1) * 8)
        }
    };
    let fill_val = if fill { read(bus, src) } else { 0 };
    for _ in 0..count {
        let v = if fill { fill_val } else { read(bus, src) };
        if size == 4 {
            bus.write32(dst, v);
        } else {
            bus.write16(dst, v as u16);
        }
        if !fill {
            src = src.wrapping_add(size);
        }
        dst = dst.wrapping_add(size);
    }
}

fn cpu_fast_set<B: Bus>(cpu: &mut Cpu, bus: &mut B) {
    let mut src = cpu.regs.get(0);
    let mut dst = cpu.regs.get(1);
    let ctl = cpu.regs.get(2);
    let count = ((ctl & 0x1F_FFFF) + 7) & !7; // rounded up to 8 words
    let fill = ctl & (1 << 24) != 0;
    if source_rejected(src, count.wrapping_mul(4)) {
        return;
    }
    let mut block = [if fill { bus.read32(src) } else { 0 }; 8];
    for _ in 0..count / 8 {
        // `cmp`, `ldmia` with its internal cycle, `stmia` and `blt`, executed from the BIOS.
        bus.idle(if fill { 5 } else { 7 });
        if !fill {
            for word in &mut block {
                *word = bus.read32(src);
                src = src.wrapping_add(4);
            }
        }
        for &word in &block {
            bus.write32(dst, word);
            dst = dst.wrapping_add(4);
        }
    }
}

// ---- affine transformations ------------------------------------------------------

fn sin_cos(theta: u16) -> (f64, f64) {
    // The BIOS uses the 8 upper bits of the angle (a table of 256 entries).
    let angle = (theta >> 8) as f64 * std::f64::consts::TAU / 256.0;
    (angle.sin(), angle.cos())
}

fn bg_affine_set<B: Bus>(cpu: &mut Cpu, bus: &mut B) {
    let mut src = cpu.regs.get(0);
    let mut dst = cpu.regs.get(1);
    for _ in 0..cpu.regs.get(2) {
        let ox = bus.read32(src) as i32 as i64;
        let oy = bus.read32(src + 4) as i32 as i64;
        let cx = bus.read16(src + 8) as i16 as i64;
        let cy = bus.read16(src + 10) as i16 as i64;
        let sx = bus.read16(src + 12) as i16 as f64;
        let sy = bus.read16(src + 14) as i16 as f64;
        let (sin, cos) = sin_cos(bus.read16(src + 16));
        src += 20;

        let pa = (sx * cos) as i64;
        let pb = (-sx * sin) as i64;
        let pc = (sy * sin) as i64;
        let pd = (sy * cos) as i64;
        let dx = ox - (pa * cx + pb * cy);
        let dy = oy - (pc * cx + pd * cy);

        bus.write16(dst, pa as u16);
        bus.write16(dst + 2, pb as u16);
        bus.write16(dst + 4, pc as u16);
        bus.write16(dst + 6, pd as u16);
        bus.write32(dst + 8, dx as u32);
        bus.write32(dst + 12, dy as u32);
        dst += 16;
    }
}

fn obj_affine_set<B: Bus>(cpu: &mut Cpu, bus: &mut B) {
    let mut src = cpu.regs.get(0);
    let mut dst = cpu.regs.get(1);
    let stride = cpu.regs.get(3);
    for _ in 0..cpu.regs.get(2) {
        let sx = bus.read16(src) as i16 as f64;
        let sy = bus.read16(src + 2) as i16 as f64;
        let (sin, cos) = sin_cos(bus.read16(src + 4));
        src += 8;
        bus.write16(dst, (sx * cos) as i64 as u16);
        bus.write16(dst + stride, (-sx * sin) as i64 as u16);
        bus.write16(dst + stride * 2, (sy * sin) as i64 as u16);
        bus.write16(dst + stride * 3, (sy * cos) as i64 as u16);
        dst += stride * 4;
    }
}

// ---- decompression ----------------------------------------------------------------------

/// Writes decompressed data. The "VRAM" variant has to write halfwords, because
/// 8-bit writes to VRAM/palette duplicate the byte.
fn write_out<B: Bus>(bus: &mut B, dst: u32, data: &[u8], halfword: bool) {
    if halfword {
        for (i, ch) in data.chunks(2).enumerate() {
            let v = ch[0] as u16 | (*ch.get(1).unwrap_or(&0) as u16) << 8;
            bus.write16(dst + i as u32 * 2, v);
        }
    } else {
        for (i, b) in data.iter().enumerate() {
            bus.write8(dst + i as u32, *b);
        }
    }
}

fn lz77<B: Bus>(cpu: &mut Cpu, bus: &mut B, vram: bool) {
    let src = cpu.regs.get(0);
    let dst = cpu.regs.get(1);
    let header = bus.read32(src);
    let size = (header >> 8) as usize;
    let mut out: Vec<u8> = Vec::with_capacity(size);
    let mut p = src + 4;
    while out.len() < size {
        let flags = bus.read8(p);
        p += 1;
        for bit in (0..8).rev() {
            if out.len() >= size {
                break;
            }
            if flags & (1 << bit) == 0 {
                out.push(bus.read8(p));
                p += 1;
            } else {
                let b0 = bus.read8(p) as usize;
                let b1 = bus.read8(p + 1) as usize;
                p += 2;
                let len = (b0 >> 4) + 3;
                let disp = (((b0 & 0xF) << 8) | b1) + 1;
                for _ in 0..len {
                    if out.len() >= size {
                        break;
                    }
                    let v = if disp <= out.len() {
                        out[out.len() - disp]
                    } else {
                        0
                    };
                    out.push(v);
                }
            }
        }
    }
    write_out(bus, dst, &out, vram);
}

fn rl_uncomp<B: Bus>(cpu: &mut Cpu, bus: &mut B, vram: bool) {
    let src = cpu.regs.get(0);
    let dst = cpu.regs.get(1);
    let size = (bus.read32(src) >> 8) as usize;
    let mut out: Vec<u8> = Vec::with_capacity(size);
    let mut p = src + 4;
    while out.len() < size {
        let flag = bus.read8(p);
        p += 1;
        if flag & 0x80 != 0 {
            let len = (flag & 0x7F) as usize + 3;
            let v = bus.read8(p);
            p += 1;
            out.extend(std::iter::repeat_n(v, len));
        } else {
            let len = (flag & 0x7F) as usize + 1;
            for _ in 0..len {
                out.push(bus.read8(p));
                p += 1;
            }
        }
    }
    out.truncate(size);
    write_out(bus, dst, &out, vram);
}

fn huffman<B: Bus>(cpu: &mut Cpu, bus: &mut B) {
    let src = cpu.regs.get(0);
    let dst = cpu.regs.get(1);
    let header = bus.read32(src);
    let bits = (header & 0xF) as usize; // symbol width: 4 or 8
    let size = (header >> 8) as usize;
    let tree = src + 4;
    let root = tree + 1;
    let mut p = tree + bus.read8(tree) as u32 * 2 + 2; // beginning of the bit stream
    let mut out: Vec<u8> = Vec::with_capacity(size + 4);
    let (mut cur_byte, mut filled) = (0u32, 0usize);
    let mut node = root; // the state of the tree carries over between words of the stream
    while out.len() < size {
        let word = bus.read32(p);
        p += 4;
        for shift in (0..32).rev() {
            let b = (word >> shift) & 1;
            let n = bus.read8(node);
            let next = (node & !1) + (n & 0x3F) as u32 * 2 + 2 + b;
            let leaf = if b == 0 { n & 0x80 != 0 } else { n & 0x40 != 0 };
            if !leaf {
                node = next;
                continue;
            }
            cur_byte |= (bus.read8(next) as u32) << filled;
            filled += bits;
            node = root;
            if filled >= 8 {
                out.push(cur_byte as u8);
                cur_byte = 0;
                filled = 0;
                if out.len() >= size {
                    break;
                }
            }
        }
    }
    while !out.len().is_multiple_of(4) {
        out.push(0); // output is written in words
    }
    for (i, ch) in out.chunks(4).enumerate() {
        bus.write32(
            dst + i as u32 * 4,
            u32::from_le_bytes([ch[0], ch[1], ch[2], ch[3]]),
        );
    }
}

fn diff_unfilter<B: Bus>(cpu: &mut Cpu, bus: &mut B, vram: bool, wide: bool) {
    let src = cpu.regs.get(0);
    let dst = cpu.regs.get(1);
    let size = (bus.read32(src) >> 8) as usize;
    let mut p = src + 4;
    if wide {
        let mut acc = 0u16;
        for i in 0..size / 2 {
            acc = acc.wrapping_add(bus.read16(p));
            p += 2;
            bus.write16(dst + i as u32 * 2, acc);
        }
    } else {
        let mut out = Vec::with_capacity(size);
        let mut acc = 0u8;
        for _ in 0..size {
            acc = acc.wrapping_add(bus.read8(p));
            p += 1;
            out.push(acc);
        }
        write_out(bus, dst, &out, vram);
    }
}

fn bit_unpack<B: Bus>(cpu: &mut Cpu, bus: &mut B) {
    let src = cpu.regs.get(0);
    let dst = cpu.regs.get(1);
    let info = cpu.regs.get(2);
    let len = bus.read16(info) as u32;
    let src_bits = bus.read8(info + 2) as u32;
    let dst_bits = bus.read8(info + 3) as u32;
    let offset_word = bus.read32(info + 4);
    let offset = offset_word & 0x7FFF_FFFF;
    let zero_flag = offset_word >> 31 != 0;

    let mut out_word = 0u32;
    let mut out_bits = 0u32;
    let mut out_addr = dst;
    for i in 0..len {
        let byte = bus.read8(src + i) as u32;
        for k in 0..(8 / src_bits) {
            let mut v = (byte >> (k * src_bits)) & ((1 << src_bits) - 1);
            if v != 0 || zero_flag {
                v = v.wrapping_add(offset);
            }
            out_word |= (v & (u32::MAX >> (32 - dst_bits))) << out_bits;
            out_bits += dst_bits;
            if out_bits >= 32 {
                bus.write32(out_addr, out_word);
                out_addr += 4;
                out_word = 0;
                out_bits = 0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::FlatBus;
    use crate::cpu::Mode;

    fn cpu_with(regs: &[(usize, u32)]) -> Cpu {
        let mut cpu = Cpu::new();
        cpu.hle_bios = true;
        cpu.regs.set_cpsr(Mode::System.bits());
        for &(r, v) in regs {
            cpu.regs.set(r, v);
        }
        cpu
    }

    #[test]
    fn div_returns_quotient_remainder_abs() {
        let mut bus = FlatBus::new(0x100);
        let mut cpu = cpu_with(&[(0, (-7i32) as u32), (1, 2)]);
        hle_swi(&mut cpu, &mut bus, 0x06);
        assert_eq!(cpu.regs.get(0) as i32, -3);
        assert_eq!(cpu.regs.get(1) as i32, -1);
        assert_eq!(cpu.regs.get(3), 3);
    }

    #[test]
    fn register_ram_reset_leaves_affine_matrices_as_identity() {
        let mut bus = FlatBus::new(0x100);
        for reg in [0x20, 0x22, 0x26, 0x30, 0x36] {
            bus.write16(IO + reg, 0x1234);
        }
        let mut cpu = cpu_with(&[(0, 0x80)]);
        hle_swi(&mut cpu, &mut bus, 0x01);
        for reg in [0x20, 0x26, 0x30, 0x36] {
            assert_eq!(bus.read16(IO + reg), 0x0100, "PA/PD at {reg:#x}");
        }
        assert_eq!(bus.read16(IO + 0x22), 0, "PB should be cleared");
    }

    #[test]
    fn sound_bias_sets_dc_level_and_keeps_other_bits() {
        let mut bus = FlatBus::new(0x100);
        bus.write16(IO + 0x88, 0x8000 | 0x0200);
        let mut cpu = cpu_with(&[(0, 0)]);
        hle_swi(&mut cpu, &mut bus, 0x19);
        assert_eq!(bus.read16(IO + 0x88), 0x8000);
        cpu.regs.set(0, 1);
        hle_swi(&mut cpu, &mut bus, 0x19);
        assert_eq!(bus.read16(IO + 0x88), 0x8200);
    }

    #[test]
    fn midi_key_to_freq_halves_per_octave_down() {
        let mut bus = FlatBus::new(0x100);
        bus.write32(0x10 + 4, 7_040 * 1024); // reference frequency of the sample
        let mut cpu = cpu_with(&[(0, 0x10), (1, 180), (2, 0)]);
        hle_swi(&mut cpu, &mut bus, 0x1F);
        assert_eq!(cpu.regs.get(0), 7_040 * 1024); // key 180 → unchanged
        cpu.regs.set(0, 0x10);
        cpu.regs.set(1, 168); // an octave lower
        hle_swi(&mut cpu, &mut bus, 0x1F);
        assert_eq!(cpu.regs.get(0), 7_040 * 512);
    }

    #[test]
    fn sqrt_is_integer_floor() {
        let around_squares = (1u32..=0xFFFF).flat_map(|r| [r * r - 1, r * r, r * r + 1]);
        for v in (0..=1000)
            .chain(around_squares)
            .chain([u32::MAX - 1, u32::MAX])
        {
            assert_eq!(bios_sqrt(v).0, v.isqrt(), "{v}");
        }
    }

    #[test]
    fn arctan_leaves_intermediate_values_in_r1_and_r3() {
        // Values measured on hardware (mGBA suite: BIOS math).
        let mut bus = FlatBus::new(0x100);
        let mut cpu = cpu_with(&[(0, 0x3FFF)]);
        hle_swi(&mut cpu, &mut bus, 0x09);
        assert_eq!(
            (cpu.regs.get(0), cpu.regs.get(1), cpu.regs.get(3)),
            (0x1FFF, 0xFFFF_C002, 0x8001)
        );
        let mut cpu = cpu_with(&[(0, 1), (1, 1)]);
        hle_swi(&mut cpu, &mut bus, 0x0A);
        assert_eq!(
            (cpu.regs.get(0), cpu.regs.get(1), cpu.regs.get(3)),
            (0x2000, 0xFFFF_C000, 0x170)
        );
    }

    #[test]
    fn math_timing_depends_on_the_arguments() {
        // The same arguments as in the "timing" section of the mGBA suite.
        assert_eq!(math_cycles(0x06, 0x1234_5678, 0xFF), Some(284));
        assert_eq!(math_cycles(0x06, 0xFF, 0x1234_5678), Some(24));
        assert_eq!(math_cycles(0x07, 0xFF, 0x1234_5678), Some(284));
        assert_eq!(math_cycles(0x08, 0, 0), Some(53));
        assert_eq!(math_cycles(0x08, 0xFF, 0), Some(168));
        assert_eq!(math_cycles(0x08, 0x1234_5678, 0), Some(1084));
        assert_eq!(math_cycles(0x09, 0xFF, 0), Some(53));
        // The sign does not make division longer, and a vector on an axis needs no polynomial.
        assert_eq!(
            math_cycles(0x06, -1000i32 as u32, 3),
            math_cycles(0x06, 1000, 3)
        );
        assert_eq!(math_cycles(0x0A, 5, 0), Some(11));
        assert_eq!(math_cycles(0x0B, 0, 0), None);
    }

    #[test]
    fn arctan2_quadrants() {
        assert_eq!(arctan2(1, 0), (0, None));
        assert_eq!(arctan2(0, 1), (0x4000, None));
        assert_eq!(arctan2(-1, 0), (0x8000, None));
        assert_eq!(arctan2(0, -1), (0xC000, None));
        assert!((arctan2(1, 1).0 - 0x2000).abs() < 0x40);
    }

    #[test]
    fn cpu_set_copies_and_fills() {
        // FlatBus ignores the upper address bits, so 0x0200_0000 is the same buffer as 0.
        const SRC: u32 = 0x0200_0000;
        let mut bus = FlatBus::new(0x1000);
        for i in 0..4u32 {
            bus.write32(i * 4, 0x1111_1111 * (i + 1));
        }
        let mut cpu = cpu_with(&[(0, SRC), (1, 0x100), (2, 4 | (1 << 26))]);
        hle_swi(&mut cpu, &mut bus, 0x0B);
        assert_eq!(bus.read32(0x10C), 0x4444_4444);

        let mut cpu = cpu_with(&[(0, SRC), (1, 0x200), (2, 3 | (1 << 24) | (1 << 26))]);
        hle_swi(&mut cpu, &mut bus, 0x0B);
        assert_eq!(
            (bus.read32(0x200), bus.read32(0x208)),
            (0x1111_1111, 0x1111_1111)
        );
    }

    #[test]
    fn cpu_set_refuses_to_read_the_bios() {
        let mut bus = FlatBus::new(0x1000);
        bus.write32(0, 0xDEAD_BEEF);
        for swi in [0x0B, 0x0C] {
            let mut cpu = cpu_with(&[(0, 0), (1, 0x100), (2, 8 | (1 << 26))]);
            hle_swi(&mut cpu, &mut bus, swi);
            assert_eq!(bus.read32(0x100), 0, "SWI {swi:#x}");
        }
    }

    #[test]
    fn lz77_decompresses_literals_and_backrefs() {
        let mut bus = FlatBus::new(0x1000);
        // header: type 0x10, size 6; flags 0b00010000: 3 literals, 1 reference
        // literals 'a','b','c'; ref: len=3 (0), disp=3 (2) -> "abc"
        let data = [0x10, 6, 0, 0, 0b0001_0000, b'a', b'b', b'c', 0x00, 0x02];
        bus.load(0, &data);
        let mut cpu = cpu_with(&[(0, 0), (1, 0x100)]);
        hle_swi(&mut cpu, &mut bus, 0x11);
        let got: Vec<u8> = (0..6).map(|i| bus.read8(0x100 + i)).collect();
        assert_eq!(&got, b"abcabc");
    }

    #[test]
    fn stub_bios_has_irq_vector() {
        let b = stub_bios();
        assert_eq!(
            u32::from_le_bytes(b[0x18..0x1C].try_into().unwrap()),
            0xEA00_0042
        );
        assert_eq!(
            u32::from_le_bytes(b[0x134..0x138].try_into().unwrap()),
            0xE510_F004
        );
    }
}
