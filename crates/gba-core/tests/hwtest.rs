//! Testy na ROM-ach sprzętowych z repozytorium nba-emu/hw-test (wyniki zmierzone na prawdziwym GBA).
//!
//! Ustaw `KVARZ_HW_TESTS` na katalog z klonem repozytorium (`git clone https://github.com/nba-emu/hw-test`).
//! ROM-y drukują wyniki tekstem (libgba), więc czytamy tekst z mapy kafelków BG0 i szukamy linii „PASS".

use std::path::PathBuf;

use gba_core::Gba;

fn screen_text(rom: &str, frames: usize) -> Option<String> {
    let dir = PathBuf::from(std::env::var_os("KVARZ_HW_TESTS")?);
    let bytes = std::fs::read(dir.join(rom)).unwrap_or_else(|e| panic!("{rom}: {e}"));
    let mut gba = Gba::new(bytes, None, true);
    for _ in 0..frames {
        gba.run_frame();
    }
    let cnt = gba.peek32(0x0400_0008) & 0xFFFF;
    let map = 0x0600_0000 + ((cnt >> 8) & 31) * 0x800;
    let mut text = String::new();
    for row in 0..20 {
        for col in 0..30 {
            let addr = map + (row * 32 + col) * 2;
            let entry = (gba.peek32(addr & !3) >> ((addr & 2) * 8)) & 0x3FF;
            text.push(
                char::from_u32(entry)
                    .filter(|c| (' '..='~').contains(c))
                    .unwrap_or(' '),
            );
        }
        text.push('\n');
    }
    Some(text)
}

/// Sprawdza, że każda z podanych etykiet ma na ekranie wynik PASS.
fn expect_pass(rom: &str, labels: &[&str]) {
    let Some(text) = screen_text(rom, 300) else {
        eprintln!("pominięto {rom}: brak KVARZ_HW_TESTS");
        return;
    };
    for label in labels {
        let line = text
            .lines()
            .find(|l| l.trim_start().starts_with(label))
            .unwrap_or_else(|| panic!("{rom}: brak linii „{label}”\n{text}"));
        assert!(line.contains("PASS"), "{rom}: {line}\n{text}");
    }
}

#[test]
fn timer_reload_and_start_stop() {
    expect_pass(
        "timer/reload/reload.gba",
        &[
            "FFF8 -- -",
            "FFF8 16 0",
            "FFF8 32 0",
            "FFF8 32 6",
            "FFF8 32 7",
            "FFFF 16 0",
            "FFFF 32 0",
        ],
    );
    expect_pass("timer/start-stop/start-stop.gba", &["1ST", "2ND"]);
}

#[test]
fn irq_delay_matches_hardware() {
    expect_pass(
        "irq/irq-delay/irq-delay.gba",
        &["IRQ TIME IWRAM", "IRQ TIME EWRAM", "IRQ TIME ROM"],
    );
}

#[test]
fn dma_latch_start_delay_and_forced_nonsequential() {
    expect_pass(
        "dma/latch/latch.gba",
        &["DMA LATCH 0", "DMA LATCH 1", "DMA LATCH 2", "BUS LATCH"],
    );
    expect_pass("dma/start-delay/start-delay.gba", &["IMM"]);
    expect_pass(
        "dma/force-nseq-access/force-nseq-access.gba",
        &["EWRAM DMA", "ROM DMA"],
    );
}

#[test]
fn haltcnt_semantics() {
    // Bezpośredni zapis nie usypia, ale CpuSet/DMA przez BIOS tak; POSTFLG przeżywa zapis zer.
    expect_pass(
        "haltcnt/haltcnt.gba",
        &[
            "HALTCNT DIRECT",
            "HALTCNT CPUSET:",
            "POSTFLG",
            "HALTCNT TIME IWRAM",
            "HALTCNT TIME ROM",
        ],
    );
}

#[test]
fn vram_mirroring_in_tile_and_bitmap_modes() {
    expect_pass(
        "ppu/vram-mirror/vram-mirror.gba",
        &[
            "M0 10000h",
            "M0 14000h",
            "M0 18000h",
            "M0 1C000h",
            "M0 CRC32",
            "M3 10000h",
            "M3 14000h",
            "M3 18000h",
            "M3 1C000h",
            "M3 CRC32",
        ],
    );
}

/// FuzzARM (DenSinH/FuzzARM): tysiące losowych instrukcji ARM/Thumb porównanych z wynikami
/// ze sprzętu. Po sukcesie ROM zatrzymuje się w pętli „End of testing" (następna instrukcja = 0x080000F0, R12 = 0);
/// przy błędzie drukuje „Failed test" i staje gdzie indziej. `KVARZ_FUZZARM` = katalog z ROM-ami.
#[test]
fn fuzzarm_random_instruction_tests() {
    let Some(dir) = std::env::var_os("KVARZ_FUZZARM").map(PathBuf::from) else {
        return;
    };
    for rom in ["FuzzARM.gba", "THUMB_DataProcessing.gba"] {
        let mut gba = Gba::new(
            std::fs::read(dir.join(rom)).expect("odczyt ROM-u"),
            None,
            true,
        );
        for _ in 0..6000 {
            gba.run_frame();
        }
        assert_eq!(
            (gba.cpu.next_instruction_addr(), gba.cpu.regs.get(12)),
            (0x0800_00F0, 0),
            "{rom}: testy nie przeszły do końca"
        );
    }
}

#[test]
fn dma_burst_into_tears_and_128kb_boundary() {
    expect_pass(
        "dma/burst-into-tears/burst-into-tears.gba",
        &["1ST VALUE", "2ND VALUE", "DMA TIME"],
    );
    // Konsola przewija się (24 wyniki na 20 wierszy), więc widać tylko wiersze DMA.
    let rows = [
        "07FFFFF8", "080003F8", "0801FFF0", "0801FFF8", "0803FFF0", "0803FFF8",
    ];
    let labels: Vec<String> = ["DMA INC", "DMA DEC"]
        .iter()
        .flat_map(|k| rows.iter().map(move |r| format!("{k} {r}")))
        .collect();
    let refs: Vec<&str> = labels.iter().skip(1).map(String::as_str).collect();
    expect_pass("bus/128kb-boundary/128kb-boundary.gba", &refs);
}
