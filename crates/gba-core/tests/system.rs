//! Testy integracyjne całego systemu na ręcznie złożonych programach ARM.

use gba_core::Gba;
use gba_core::bus::Bus;

/// Koduje `mov rd, #imm` z dowolną reprezentowalną stałą (rotacja dobierana automatycznie).
fn mov_imm(rd: u32, value: u32) -> u32 {
    imm_op(0xE3A0_0000, rd, 0, value)
}

fn orr_imm(rd: u32, rn: u32, value: u32) -> u32 {
    imm_op(0xE380_0000, rd, rn, value)
}

fn imm_op(base: u32, rd: u32, rn: u32, value: u32) -> u32 {
    for rot in 0..16 {
        let imm = value.rotate_left(rot * 2);
        if imm <= 0xFF {
            return base | rn << 16 | rd << 12 | rot << 8 | imm;
        }
    }
    panic!("stała {value:#x} nie jest kodowalna jako immediate ARM");
}

/// `strh rd, [rn, #off]` (off ≤ 0xFF)
fn strh(rd: u32, rn: u32, off: u32) -> u32 {
    0xE1C0_00B0 | rn << 16 | rd << 12 | (off >> 4) << 8 | (off & 0xF)
}

fn ldrh(rd: u32, rn: u32, off: u32) -> u32 {
    0xE1D0_00B0 | rn << 16 | rd << 12 | (off >> 4) << 8 | (off & 0xF)
}

/// `b` z adresu `from` do `to` (oba w bajtach).
fn branch(from: u32, to: u32) -> u32 {
    0xEA00_0000 | (((to as i32 - from as i32 - 8) >> 2) as u32 & 0x00FF_FFFF)
}

fn rom_from_words(code: &[u32], handler_at: usize, handler: &[u32]) -> Vec<u8> {
    let mut rom = vec![0u8; 0x400];
    for (i, w) in code.iter().enumerate() {
        rom[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
    }
    for (i, w) in handler.iter().enumerate() {
        let o = handler_at + i * 4;
        rom[o..o + 4].copy_from_slice(&w.to_le_bytes());
    }
    rom
}

/// Program: włącza IRQ VBlank, a w pętli woła `VBlankIntrWait` (SWI 5) i zlicza obroty w R4.
/// Handler IRQ potwierdza przerwanie i ustawia flagę BIOS pod 0x03007FF8 – jak biblioteki gier.
fn vblank_rom() -> Vec<u8> {
    const HANDLER: u32 = 0x80;
    let code = [
        mov_imm(0, 0x0400_0000),
        mov_imm(1, 0x0800_0000),
        orr_imm(1, 1, HANDLER),
        mov_imm(2, 0x0300_0000),
        orr_imm(2, 2, 0x7F00),
        orr_imm(2, 2, 0xFC),
        0xE582_1000, // str r1, [r2]       ; wektor IRQ gry = [0x03007FFC]
        mov_imm(1, 8),
        strh(1, 0, 4), // DISPSTAT: VBlank IRQ enable
        0xE280_5C02,   // add r5, r0, #0x200
        mov_imm(1, 1),
        0xE1C5_10B0, // strh r1, [r5]      ; IE = VBLANK
        0xE1C5_10B8, // strh r1, [r5, #8]  ; IME = 1
        // pętla (adres 0x34):
        0xEF05_0000, // swi 5              ; VBlankIntrWait
        0xE284_4001, // add r4, r4, #1
        branch(0x3C, 0x34),
    ];
    let handler = [
        0xE590_1200, // ldr r1, [r0, #0x200]  ; IE | IF << 16
        0xE001_1821, // and r1, r1, r1, lsr #16
        0xE280_2C02, // add r2, r0, #0x200
        0xE1C2_10B2, // strh r1, [r2, #2]     ; potwierdzenie IF
        mov_imm(2, 0x0300_0000),
        orr_imm(2, 2, 0x7F00),
        orr_imm(2, 2, 0xF8),
        ldrh(3, 2, 0),
        0xE183_3001, // orr r3, r3, r1
        strh(3, 2, 0),
        0xE12F_FF1E, // bx lr
    ];
    rom_from_words(&code, HANDLER as usize, &handler)
}

#[test]
fn vblank_irq_with_hle_intr_wait_counts_frames() {
    let mut gba = Gba::new(vblank_rom(), None, true);
    for _ in 0..10 {
        gba.run_frame();
    }
    let r4 = gba.cpu.regs.get(4);
    assert!(
        (8..=10).contains(&r4),
        "oczekiwano ~10 obrotów pętli (po 1 na VBlank), jest {r4}"
    );
}

/// Program konfiguruje kanał prostokątny 1 i zapętla się; sprawdzamy, że do wyjścia audio trafia sygnał.
#[test]
fn psg_square_channel_is_audible_through_the_bus() {
    let code = [
        mov_imm(0, 0x0400_0000),
        mov_imm(1, 0x80),
        strh(1, 0, 0x84), // SOUNDCNT_X: zasilanie APU
        mov_imm(1, 0xFF00),
        orr_imm(1, 1, 0x77),
        strh(1, 0, 0x80), // SOUNDCNT_L: wszystkie kanały L+R, głośność 7
        mov_imm(1, 2),
        strh(1, 0, 0x82), // SOUNDCNT_H: PSG 100%
        mov_imm(1, 0xF000),
        orr_imm(1, 1, 0x80),
        strh(1, 0, 0x62), // SOUND1CNT_H: głośność 15, duty 50%
        mov_imm(1, 0x8000),
        orr_imm(1, 1, 0x400),
        strh(1, 0, 0x64), // SOUND1CNT_X: częstotliwość + trigger
        branch(0x38, 0x38),
    ];
    let rom = rom_from_words(&code, 0x100, &[]);
    let mut gba = Gba::new(rom, None, true);
    let mut samples = Vec::new();
    for _ in 0..6 {
        gba.run_frame();
        gba.drain_audio(&mut samples);
    }
    // Pierwsza klatka trwa tylko 160 linii (start od linii 0), kolejne po 228:
    // razem 1300 linii * 1232 cykle / 512 ≈ 3128 ramek stereo przy 32768 Hz.
    assert!(
        samples.len() > 3000 * 2,
        "za mało próbek: {}",
        samples.len()
    );
    let peak = samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    assert!(
        peak > 0.02,
        "dźwięk powinien być słyszalny, szczyt = {peak}"
    );
    // Fala prostokątna 50% zmienia znak wokół zera po filtrze DC.
    assert!(samples.iter().any(|&s| s > 0.01) && samples.iter().any(|&s| s < -0.01));
}

#[test]
fn run_frame_advances_exactly_one_frame_of_cycles() {
    // Pusta pętla `b .`: licznik linii musi wrócić do tej samej wartości po pełnej klatce.
    let rom = rom_from_words(&[branch(0, 0)], 0x100, &[]);
    let mut gba = Gba::new(rom, None, true);
    gba.run_frame();
    let v1 = gba.bus.ppu.vcount;
    gba.run_frame();
    assert_eq!(gba.bus.ppu.vcount, v1);
    assert_eq!(v1, 160);
}

/// Zapis SRAM: program zapisuje bajt, rdzeń zgłasza zmianę, a po „restarcie" z wczytanym
/// zapisem bajt jest widoczny pod tym samym adresem.
#[test]
fn sram_save_roundtrip_survives_restart() {
    use gba_core::bus::Bus;

    let code = [
        mov_imm(0, 0x0E00_0000),
        mov_imm(1, 0x5A),
        0xE5C0_1000, // strb r1, [r0]
        branch(0x0C, 0x0C),
    ];
    let mut rom = rom_from_words(&code, 0x100, &[]);
    rom[0x200..0x209].copy_from_slice(b"SRAM_V113"); // znacznik SDK używany do wykrycia typu zapisu

    let mut gba = Gba::new(rom.clone(), None, true);
    gba.run_frame();
    let save = gba
        .take_save_if_dirty()
        .expect("zapis do SRAM powinien oznaczyć pamięć jako zmienioną");
    assert_eq!(save[0], 0x5A);
    assert!(
        gba.take_save_if_dirty().is_none(),
        "flaga zmiany jest kasowana po odczycie"
    );

    let mut restarted = Gba::new(rom, None, true);
    restarted.load_save(&save);
    assert_eq!(restarted.bus.read8(0x0E00_0000), 0x5A);
}

/// Stan po zapisie i wczytaniu musi prowadzić do identycznego przebiegu (determinizm).
#[test]
fn save_state_roundtrip_is_deterministic() {
    let mut gba = Gba::new(vblank_rom(), None, true);
    for _ in 0..5 {
        gba.run_frame();
    }
    let state = gba.save_state();

    for _ in 0..7 {
        gba.run_frame();
    }
    let expected = (gba.cpu.regs.get(4), gba.snapshot());

    // Zmieniamy emulator po drodze, żeby wczytanie naprawdę coś przywracało.
    for _ in 0..3 {
        gba.run_frame();
    }
    gba.load_state(&state).expect("wczytanie stanu");
    for _ in 0..7 {
        gba.run_frame();
    }
    assert_eq!((gba.cpu.regs.get(4), gba.snapshot()), expected);
}

#[test]
fn save_state_into_fresh_instance_and_rejects_foreign_data() {
    let mut a = Gba::new(vblank_rom(), None, true);
    for _ in 0..4 {
        a.run_frame();
    }
    let state = a.save_state();
    let mut b = Gba::new(vblank_rom(), None, true);
    b.load_state(&state).expect("ten sam ROM");
    a.run_frame();
    b.run_frame();
    assert_eq!(a.snapshot(), b.snapshot());

    // Uszkodzony plik oraz inna gra nie mogą zmienić emulatora.
    let before = b.snapshot();
    let mut broken = state.clone();
    let mid = broken.len() / 2;
    broken[mid] ^= 0xFF;
    assert!(b.load_state(&broken).is_err());
    assert!(b.load_state(&state[..state.len() / 2]).is_err());
    let mut other_rom = vblank_rom();
    other_rom[0x3F0] = 0x55;
    let mut c = Gba::new(other_rom, None, true);
    assert!(c.load_state(&state).is_err());
    assert_eq!(b.snapshot(), before);
}

#[test]
fn cheats_are_frozen_into_memory_every_frame() {
    use gba_core::cheats;
    let mut gba = Gba::new(vblank_rom(), None, true);
    gba.set_cheats(cheats::parse("02000010 000000AB\n12000012 0000CAFE").unwrap());
    for _ in 0..3 {
        gba.run_frame();
        gba.bus.write8(0x0200_0010, 0); // gra „nadpisuje" wartość…
    }
    gba.run_frame(); // …a kod przywraca ją na początku klatki
    assert_eq!(gba.peek32(0x0200_0010) & 0xFF, 0xAB);
    assert_eq!(gba.peek32(0x0200_0010) >> 16, 0xCAFE);
}

#[test]
fn rom_patch_codes_apply_and_are_undone() {
    use gba_core::cheats;

    let mut rom = vec![0u8; 0x400];
    rom[..4].copy_from_slice(&0xEAFF_FFFEu32.to_le_bytes()); // b .
    rom[0x200..0x204].copy_from_slice(&0x1122_3344u32.to_le_bytes());
    let mut gba = Gba::new(rom, None, true);
    let patch = |addr, value| cheats::Cheat::new(addr, value, cheats::Width::Half);
    // Dwie łatki w to samo miejsce i jedna poza ROM-em.
    gba.set_cheats(vec![
        patch(0x0800_0200, 0xAAAA),
        patch(0x0800_0200, 0xBEEF),
        patch(0x09FF_FFFE, 0x1234),
    ]);
    gba.run_frame();
    assert_eq!(gba.peek32(0x0800_0200), 0x1122_BEEF);
    gba.set_cheats(Vec::new());
    assert_eq!(gba.peek32(0x0800_0200), 0x1122_3344, "ROM jak przed kodami");
}

#[test]
fn code_breaker_key_condition_reads_the_real_pad() {
    use gba_core::cheats;
    use gba_core::gba::key;
    let mut gba = Gba::new(vblank_rom(), None, true);
    // Zapis tylko przy wciśniętych L + R.
    gba.set_cheats(cheats::parse("D0000020 0300\n32000010 00AB").unwrap());
    gba.set_keys(key::R);
    gba.run_frame();
    assert_eq!(gba.peek32(0x0200_0010), 0, "samo R nie wystarcza");
    gba.set_keys(key::L | key::R);
    gba.run_frame();
    assert_eq!(gba.peek32(0x0200_0010), 0xAB);
}

/// Test odporności: ROM z losowych bajtów zmusza CPU do wykonywania śmieci (nieznane
/// instrukcje, losowe zapisy do I/O, DMA, timerów, dźwięku). Emulator nie może spanikować,
/// a save state z takiego stanu musi dać się wczytać z powrotem.
#[test]
fn random_garbage_roms_never_panic() {
    for seed in 1..=24u64 {
        let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut next = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        let len = 0x200 + (next() % 0x8000) as usize;
        let mut rom: Vec<u8> = (0..len).map(|_| next() as u8).collect();
        // Skok na początek kodu zamiast dużej liczby bezużytecznych wyjątków od razu.
        rom[3] = 0xEA;
        let mut gba = Gba::new(rom, None, true);
        gba.set_keys(next() as u16);
        for frame in 0..12 {
            gba.run_frame();
            let mut audio = Vec::new();
            gba.drain_audio(&mut audio);
            assert!(
                audio.iter().all(|s| s.is_finite()),
                "seed {seed}, klatka {frame}: dźwięk nie jest skończony"
            );
        }
        let snapshot = gba.snapshot();
        assert!(gba.restore(&snapshot), "seed {seed}: snapshot nie wraca");
    }
}

#[test]
fn tiny_and_empty_roms_do_not_panic() {
    for len in [0usize, 1, 3, 4, 100, 0x1C0] {
        let mut gba = Gba::new(vec![0; len], None, true);
        for _ in 0..3 {
            gba.run_frame();
        }
    }
}
