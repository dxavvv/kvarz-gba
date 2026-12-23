//! Zastępczy BIOS: funkcje SWI zaimplementowane w Rust (HLE) oraz minimalny
//! obraz BIOS-u z wektorem IRQ.
//!
//! Oryginalny BIOS jest chroniony prawem autorskim i nie jest dołączony.
//! Gry go potrzebują tylko do (a) wywołań `SWI` oraz (b) dispatchera przerwań
//! pod adresem 0x18, który skacze przez `[0x03007FFC]`. Jedno i drugie
//! emulujemy; użytkownik może też podać własny plik BIOS-u (wtedy HLE jest wyłączone).

use crate::bus::Bus;
use crate::cpu::Cpu;

const IO: u32 = 0x0400_0000;
const REG_IME: u32 = IO + 0x208;
const REG_HALTCNT: u32 = IO + 0x301;
/// Flagi przerwań „sprawdzone" przez IntrWait; handler gry ORuje tu bity.
const BIOS_IF_FLAGS: u32 = 0x0300_7FF8;

/// Obraz BIOS-u (16 KiB) z wektorami i dispatcherem IRQ identycznym jak w oryginale.
pub fn stub_bios() -> Vec<u8> {
    let mut bios = vec![0u8; 0x4000];
    let mut put = |addr: usize, words: &[u32]| {
        for (i, w) in words.iter().enumerate() {
            bios[addr + i * 4..addr + i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
    };
    put(0x04, &[0xE1B0_F00E]); // undefined: movs pc, lr
    put(0x08, &[0xE1B0_F00E]); // SWI:       movs pc, lr (używane tylko bez HLE)
    put(0x18, &[0xEA00_0042]); // IRQ: b 0x128
    put(
        0x128,
        &[
            0xE92D_500F, // stmfd sp!, {r0-r3, r12, lr}
            0xE3A0_0301, // mov   r0, #0x04000000
            0xE28F_E000, // add   lr, pc, #0
            0xE510_F004, // ldr   pc, [r0, #-4]     ; [0x03FFFFFC] = handler gry
            0xE8BD_500F, // ldmfd sp!, {r0-r3, r12, lr}
            0xE25E_F004, // subs  pc, lr, #4
            // Początek handlera SWI z oryginału: po powrocie z IRQ pipeline pobrał już
            // opcod spod 0x144, a gry (jsmolka bios, test 4) potrafią go odczytać.
            0xE92D_5800, // stmfd sp!, {r11, r12, lr}
            0xE55E_C002, // ldrb  r12, [lr, #-2]
        ],
    );
    bios
}

/// Punkt wejścia HLE: wywoływany przez CPU zamiast wyjątku SWI.
/// Przybliżony koszt (cykle) wejścia do prawdziwego BIOS-u przez SWI i wyjścia z niego: skok do
/// wektora, dispatcher, tablica funkcji, prolog – oraz epilog i powrót. Wartości dobrane tak,
/// by `CpuSet` do HALTCNT miał te same czasy co na sprzęcie (nba hw-test: haltcnt).
const SWI_ENTRY_CYCLES: u32 = 59;
const SWI_EXIT_CYCLES: u32 = 46;
/// `Halt`/`Stop` to jeden zapis i `bx lr`, więc powrót po przebudzeniu jest krótszy niż po
/// funkcjach z pętlami (mGBA suite: SIO timing).
const HALT_EXIT_CYCLES: u32 = 27;
/// Powrót z `IntrWait`, skalibrowany tym, jak szybko gra rusza dalej po przebudzeniu
/// (mGBA suite: timery z preskalerem startują wtedy w tej samej fazie co na sprzęcie).
const INTR_WAIT_EXIT_CYCLES: u32 = 40;

pub fn hle_swi<B: Bus>(cpu: &mut Cpu, bus: &mut B, num: u8) {
    let intr = matches!(num, 0x04 | 0x05);
    // `IntrWait` po przerwaniu wykonuje się u nas ponownie, ale na sprzęcie to tylko kolejny
    // obrót pętli wewnątrz BIOS-u: bez drugiego wejścia przez SWI (mGBA suite: timer count-up).
    if !(intr && cpu.swi_retry) {
        bus.idle(SWI_ENTRY_CYCLES);
    }
    // Po prawdziwym SWI ostatnio pobranym opcodem BIOS-u jest ten spod 0x188+8
    // (`mov r2, #4`); odczyt BIOS-u z gry zwraca właśnie jego (jsmolka bios, test 2).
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
        0x08 => cpu.regs.set(0, isqrt(cpu.regs.get(0))),
        0x09 => {
            // Prawdziwy BIOS zostawia w r1 i r3 wartości pośrednie wielomianu.
            let t = arctan(cpu.regs.get(0) as i32);
            cpu.regs.set(0, t.angle as u32);
            cpu.regs.set(1, t.a as u32);
            cpu.regs.set(3, t.b as u32);
        }
        0x0A => {
            let (angle, a) = arctan2(cpu.regs.get(0) as i32, cpu.regs.get(1) as i32);
            cpu.regs.set(0, angle as u16 as u32);
            if let Some(a) = a {
                cpu.regs.set(1, a as u32);
            }
            cpu.regs.set(3, 0x170); // stała z prawdziwego BIOS-u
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
            // MidiKey2Freq(wave, key, fine): częstotliwość próbki dla danej nuty MIDI.
            // Prawdziwy BIOS liczy tablicami całkowitoliczbowymi; wynik zmiennoprzecinkowy
            // może się różnić o jedną jednostkę na najmłodszym bicie.
            let base = bus.read32(cpu.regs.get(0).wrapping_add(4)) as f64;
            let (key, fine) = (cpu.regs.get(1) as u8 as f64, cpu.regs.get(2) as u8 as f64);
            cpu.regs.set(
                0,
                (base / ((180.0 - key - fine / 256.0) / 12.0).exp2()) as u32,
            );
        }
        0x27 => bus.write8(REG_HALTCNT, cpu.regs.get(2) as u8), // CustomHalt
        _ => {} // sterownik dźwięku BIOS-u (0x1A+) i inne rzadkie funkcje: no-op
    }
    // Czekający `IntrWait` nie wychodzi jeszcze z BIOS-u, więc za wyjście płaci dopiero na końcu.
    if !(intr && cpu.swi_retry) {
        bus.bios_exit_cost(match num {
            0x02 | 0x03 => HALT_EXIT_CYCLES,
            0x04 | 0x05 => INTR_WAIT_EXIT_CYCLES,
            _ => SWI_EXIT_CYCLES,
        });
    }
    // Prawdziwy BIOS wraca z SWI przez `movs pc, lr`, czyli opróżnia potok i pobiera od nowa
    // dwa opcody z adresu powrotu (to kosztuje, zwłaszcza w ROM-ie).
    if !cpu.flushed {
        // Podczas wykonywania SWI `next_instruction_addr` wskazuje samą instrukcję SWI.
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
        clear(bus, IO + 0x04, 0x54); // rejestry wideo (poza DISPCNT)
        // Prawdziwy BIOS zostawia macierze afiniczne BG2/BG3 jako jedność (PA = PD = 0x100); gry
        // (np. Pokémon FireRed w scenie Oaka) polegają na tym i nigdy ich nie ustawiają.
        for reg in [0x20, 0x26, 0x30, 0x36] {
            bus.write16(IO + reg, 0x0100);
        }
        clear(bus, IO + 0xB0, 0x30); // DMA
        clear(bus, IO + 0x100, 0x10); // timery
        bus.write16(IO, 0x0080); // wymuszony blank – tak zostawia BIOS
    }
}

// ---- dźwięk -----------------------------------------------------------------

/// SWI 0x19 `SoundBias`: ustawia poziom DC wyjścia dźwięku (bity 1–9 SOUNDBIAS) na 0x200
/// lub 0. Prawdziwy BIOS zmienia go stopniowo, by uniknąć trzasku; my skaczemy od razu,
/// bo APU i tak filtruje składową stałą.
fn sound_bias<B: Bus>(bus: &mut B, high: bool) {
    let reg = bus.read16(IO + 0x88);
    let bias = if high { 0x200 } else { 0 };
    bus.write16(IO + 0x88, (reg & !0x3FE) | bias);
}

// ---- oczekiwanie na przerwania ------------------------------------------------

/// `IntrWait`/`VBlankIntrWait`. Jeśli żądane przerwanie jeszcze nie nadeszło,
/// usypiamy CPU i **cofamy PC na SWI** – po obsłużeniu IRQ instrukcja wykona się
/// ponownie i sprawdzi flagi ponownie (jak pętla w prawdziwym BIOS-ie).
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
    // PC wskazuje A+8 (ARM) / A+4 (Thumb), gdzie A to adres SWI.
    let swi_addr = cpu
        .regs
        .pc()
        .wrapping_sub(if cpu.regs.thumb() { 4 } else { 8 });
    cpu.write_pc(bus, swi_addr);
}

// ---- matematyka --------------------------------------------------------------

fn div(cpu: &mut Cpu, num: i32, den: i32) {
    let (q, r) = if den == 0 {
        // Na sprzęcie BIOS wpada w pętlę; zwracamy wartości jak dla dzielenia przez ~0.
        (if num < 0 { -1 } else { 1 }, num)
    } else {
        (num.wrapping_div(den), num.wrapping_rem(den))
    };
    cpu.regs.set(0, q as u32);
    cpu.regs.set(1, r as u32);
    cpu.regs.set(3, (q as i64).unsigned_abs() as u32);
}

fn isqrt(v: u32) -> u32 {
    let mut lo = 0u64;
    let mut hi = 0x1_0000u64;
    while lo + 1 < hi {
        let mid = (lo + hi) / 2;
        if mid * mid <= v as u64 {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    lo as u32
}

/// Wynik `ArcTan` razem z tym, co BIOS przy okazji zostawia w rejestrach.
struct Atan {
    angle: i32,
    /// `-(tan²)` w 1.14 (trafia do r1).
    a: i32,
    /// Wartość wielomianu przed ostatnim mnożeniem (trafia do r3).
    b: i32,
}

/// Aproksymacja wielomianowa z oryginalnego BIOS-u (wejście: tan w 1.14).
fn arctan(i: i32) -> Atan {
    // Wszystkie mnożenia zawijają się jak 32-bitowe rejestry – wejście spoza
    // zakresu ±0x4000 też daje deterministyczny wynik (jsmolka/Peter Lemon testują takie).
    let a = (i.wrapping_mul(i) >> 14).wrapping_neg();
    let mut b = (0xA9i32.wrapping_mul(a) >> 14).wrapping_add(0x390);
    for c in [0x91C, 0xFB6, 0x16AA, 0x2081, 0x3651, 0xA2F9] {
        b = (b.wrapping_mul(a) >> 14).wrapping_add(c);
    }
    Atan {
        angle: i.wrapping_mul(b) >> 16,
        a,
        b,
    }
}

/// Kąt wektora (x, y) oraz wartość r1 po wywołaniu (`None` – BIOS jej nie rusza, bo dla
/// wektorów na osiach nie liczy wielomianu).
fn arctan2(x: i32, y: i32) -> (i32, Option<i32>) {
    if y == 0 {
        return (if x >= 0 { 0 } else { 0x8000 }, None);
    }
    if x == 0 {
        return (if y >= 0 { 0x4000 } else { 0xC000 }, None);
    }
    // Ośmiu oktantom odpowiada: baza kąta i to, czy liczymy y/x, czy (z minusem) x/y.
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
    (angle, Some(t.a))
}

// ---- kopiowanie ----------------------------------------------------------------

/// Prawdziwy BIOS nie pozwala się odczytać: `CpuSet`/`CpuFastSet` nic nie robią, gdy początek
/// lub koniec źródła wypada poniżej 0x02000000 (także w lustrach tego obszaru).
fn source_rejected(src: u32, bytes: u32) -> bool {
    src & 0x0E00_0000 == 0 || src.wrapping_add(bytes) & 0x0E00_0000 == 0
}

// Adresów celowo nie wyrównujemy: BIOS też tego nie robi. Pamięci 16/32-bitowe ignorują młodsze
// bity same, a SRAM (8-bit) je widzi – różnica jest więc obserwowalna (mGBA suite: Memory).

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
    // BIOS czyta półsłowa przez `ldrh`, a ten spod nieparzystego adresu rotuje wynik o 8 bitów.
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
    let count = ((ctl & 0x1F_FFFF) + 7) & !7; // zaokrąglane w górę do 8 słów
    let fill = ctl & (1 << 24) != 0;
    if source_rejected(src, count.wrapping_mul(4)) {
        return;
    }
    let fill_val = if fill { bus.read32(src) } else { 0 };
    for _ in 0..count {
        let v = if fill { fill_val } else { bus.read32(src) };
        bus.write32(dst, v);
        if !fill {
            src = src.wrapping_add(4);
        }
        dst = dst.wrapping_add(4);
    }
}

// ---- transformacje afiniczne ------------------------------------------------------

fn sin_cos(theta: u16) -> (f64, f64) {
    // BIOS korzysta z 8 starszych bitów kąta (tablica 256 wpisów).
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

// ---- dekompresja ----------------------------------------------------------------------

/// Zapisuje zdekompresowane dane. Wariant „VRAM" musi pisać półsłowami, bo
/// 8-bitowe zapisy do VRAM/palety duplikują bajt.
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
    let bits = (header & 0xF) as usize; // szerokość symbolu: 4 lub 8
    let size = (header >> 8) as usize;
    let tree = src + 4;
    let root = tree + 1;
    let mut p = tree + bus.read8(tree) as u32 * 2 + 2; // początek strumienia bitów
    let mut out: Vec<u8> = Vec::with_capacity(size + 4);
    let (mut cur_byte, mut filled) = (0u32, 0usize);
    let mut node = root; // stan drzewa przechodzi między słowami strumienia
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
        out.push(0); // wyjście zapisywane jest słowami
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
            assert_eq!(bus.read16(IO + reg), 0x0100, "PA/PD przy {reg:#x}");
        }
        assert_eq!(bus.read16(IO + 0x22), 0, "PB ma zostać wyzerowane");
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
        bus.write32(0x10 + 4, 7_040 * 1024); // częstotliwość wzorcowa próbki
        let mut cpu = cpu_with(&[(0, 0x10), (1, 180), (2, 0)]);
        hle_swi(&mut cpu, &mut bus, 0x1F);
        assert_eq!(cpu.regs.get(0), 7_040 * 1024); // klawisz 180 → bez zmiany
        cpu.regs.set(0, 0x10);
        cpu.regs.set(1, 168); // oktawa niżej
        hle_swi(&mut cpu, &mut bus, 0x1F);
        assert_eq!(cpu.regs.get(0), 7_040 * 512);
    }

    #[test]
    fn sqrt_is_integer_floor() {
        assert_eq!(isqrt(0), 0);
        assert_eq!(isqrt(99), 9);
        assert_eq!(isqrt(100), 10);
        assert_eq!(isqrt(u32::MAX), 65535);
    }

    #[test]
    fn arctan_leaves_intermediate_values_in_r1_and_r3() {
        // Wartości zmierzone na sprzęcie (mGBA suite: BIOS math).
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
    fn arctan2_quadrants() {
        assert_eq!(arctan2(1, 0), (0, None));
        assert_eq!(arctan2(0, 1), (0x4000, None));
        assert_eq!(arctan2(-1, 0), (0x8000, None));
        assert_eq!(arctan2(0, -1), (0xC000, None));
        assert!((arctan2(1, 1).0 - 0x2000).abs() < 0x40);
    }

    #[test]
    fn cpu_set_copies_and_fills() {
        // FlatBus ignoruje starsze bity adresu, więc 0x0200_0000 to ten sam bufor co 0.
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
        // nagłówek: typ 0x10, rozmiar 6; flagi 0b00010000: 3 literały, 1 referencja
        // literały 'a','b','c'; ref: len=3 (0), disp=3 (2) -> "abc"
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
