//! Tests on the hardware ROMs from the nba-emu/hw-test repository (results measured on a real GBA).
//!
//! Set `KVARZ_HW_TESTS` to the directory with a clone of the repository (`git clone https://github.com/nba-emu/hw-test`).
//! The ROMs print their results as text (libgba), so we read the text from the BG0 tile map and look for "PASS" lines.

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

/// Checks that each of the given labels has the result PASS on the screen.
fn expect_pass(rom: &str, labels: &[&str]) {
    let Some(text) = screen_text(rom, 300) else {
        eprintln!("skipped {rom}: KVARZ_HW_TESTS is not set");
        return;
    };
    for label in labels {
        let line = text
            .lines()
            .find(|l| l.trim_start().starts_with(label))
            .unwrap_or_else(|| panic!("{rom}: no line \"{label}\"\n{text}"));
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
    // A direct write does not put the CPU to sleep, but CpuSet/DMA through the BIOS does; POSTFLG survives writing zeros.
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

/// FuzzARM (DenSinH/FuzzARM): thousands of random ARM/Thumb instructions compared with results
/// from hardware. On success the ROM stops in the "End of testing" loop (next instruction = 0x080000F0, R12 = 0);
/// on an error it prints "Failed test" and stops elsewhere. `KVARZ_FUZZARM` = directory with the ROMs.
#[test]
fn fuzzarm_random_instruction_tests() {
    let Some(dir) = std::env::var_os("KVARZ_FUZZARM").map(PathBuf::from) else {
        return;
    };
    for rom in ["FuzzARM.gba", "THUMB_DataProcessing.gba"] {
        let mut gba = Gba::new(
            std::fs::read(dir.join(rom)).expect("could not read the ROM"),
            None,
            true,
        );
        for _ in 0..6000 {
            gba.run_frame();
        }
        assert_eq!(
            (gba.cpu.next_instruction_addr(), gba.cpu.regs.get(12)),
            (0x0800_00F0, 0),
            "{rom}: the tests did not run to the end"
        );
    }
}

#[test]
fn dma_burst_into_tears_and_128kb_boundary() {
    expect_pass(
        "dma/burst-into-tears/burst-into-tears.gba",
        &["1ST VALUE", "2ND VALUE", "DMA TIME"],
    );
    // The console scrolls (24 results on 20 lines), so only the DMA lines are visible.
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
