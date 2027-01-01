//! Conformance tests on the `jsmolka/gba-tests` ROMs (MIT licence, downloaded separately).
//!
//! Set `KVARZ_TEST_ROMS` to the directory with a clone of the repository, e.g.
//! `git clone https://github.com/jsmolka/gba-tests` and
//! `KVARZ_TEST_ROMS=./gba-tests cargo test -p gba-core --test jsmolka -- --nocapture`.
//! Without the variable the tests are skipped. Result: R12 == 0 at the end = all tests
//! passed, otherwise R12 holds the number of the first failed one.

use std::path::PathBuf;

use gba_core::Gba;

fn rom_dir() -> Option<PathBuf> {
    std::env::var_os("KVARZ_TEST_ROMS").map(PathBuf::from)
}

/// Result of running a test ROM.
struct Outcome {
    r12: u32,
    /// PC at the end: a test ROM finishes in the loop `idle: b idle`.
    pc: u32,
    /// `true` if PC has not changed for additional frames (the CPU sits in the final loop).
    parked: bool,
    frame: Vec<u32>,
}

/// Runs a ROM for `frames` frames (+2 control frames to see whether the CPU stays in the final loop).
fn run_rom(relative: &str, frames: usize) -> Option<Outcome> {
    let path = rom_dir()?.join(relative);
    let rom = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut gba = Gba::new(rom, None, true);
    for _ in 0..frames {
        gba.run_frame();
    }
    let pc = gba.cpu.next_instruction_addr();
    gba.run_frame();
    gba.run_frame();
    let parked = gba.cpu.next_instruction_addr() == pc;
    Some(Outcome {
        r12: gba.cpu.regs.get(12),
        pc,
        parked,
        frame: gba.framebuffer().to_vec(),
    })
}

/// R12 == 0 is also the initial state, so by itself it proves nothing; we also require
/// the CPU to have reached the final loop in ROM (the tests did not run astray).
fn expect_pass(relative: &str, frames: usize) {
    match run_rom(relative, frames) {
        None => eprintln!("skipped {relative}: KVARZ_TEST_ROMS is not set"),
        Some(o) => {
            assert_eq!(o.r12, 0, "{relative}: first failed test = {}", o.r12);
            // The final loop lies in ROM; `nes.gba` first copies itself to VRAM (0x06…).
            let region = o.pc >> 24;
            assert!(
                matches!(region, 6 | 8 | 9) && o.parked,
                "{relative}: the CPU did not finish the tests (PC = {:#010x})",
                o.pc
            );
        }
    }
}

#[test]
fn arm() {
    expect_pass("arm/arm.gba", 120);
}

#[test]
fn thumb() {
    expect_pass("thumb/thumb.gba", 120);
}

#[test]
fn memory() {
    expect_pass("memory/memory.gba", 240);
}

#[test]
fn nes() {
    // nes.gba checks, among others, running code from VRAM and the pipeline model.
    expect_pass("nes/nes.gba", 240);
}

#[test]
fn ppu_demos_draw_something() {
    for rom in ["ppu/hello.gba", "ppu/stripes.gba", "ppu/shades.gba"] {
        if let Some(o) = run_rom(rom, 10) {
            assert!(
                o.frame.iter().any(|&p| p != o.frame[0]),
                "{rom}: the picture is uniform"
            );
        }
    }
}

#[test]
fn save_roms_run() {
    for rom in [
        "save/sram.gba",
        "save/flash64.gba",
        "save/flash128.gba",
        "save/none.gba",
    ] {
        expect_pass(rom, 180);
    }
}

#[test]
fn bios() {
    // bios.gba checks the BIOS functions (HLE) and the read protection of the BIOS.
    expect_pass("bios/bios.gba", 240);
}

/// Save state on real ROMs (different kinds of save memory): after loading a state the
/// emulation must run bit for bit as it did the first time.
#[test]
fn save_states_are_deterministic_on_real_roms() {
    let Some(dir) = rom_dir() else { return };
    for rom in [
        "thumb/thumb.gba",
        "save/sram.gba",
        "save/flash128.gba",
        "ppu/hello.gba",
    ] {
        let bytes = std::fs::read(dir.join(rom)).unwrap_or_else(|e| panic!("{rom}: {e}"));
        let mut gba = Gba::new(bytes, None, true);
        for _ in 0..20 {
            gba.run_frame();
        }
        let state = gba.save_state();
        for _ in 0..25 {
            gba.run_frame();
        }
        let expected = (gba.snapshot(), gba.framebuffer().to_vec());
        gba.load_state(&state)
            .unwrap_or_else(|e| panic!("{rom}: {e}"));
        for _ in 0..25 {
            gba.run_frame();
        }
        assert!(
            expected == (gba.snapshot(), gba.framebuffer().to_vec()),
            "{rom}: the state diverged after loading"
        );
    }
}

/// Smoke test: every ROM from `KVARZ_EXTRA_ROMS` (e.g. the PeterLemon/GBA demos) must run 120 frames
/// without a panic. Sound demos may have an empty screen, so uniform pictures are only reported,
/// and the test fails only when they are the majority (then the core breaks something globally).
#[test]
fn extra_roms_smoke() {
    let Some(dir) = std::env::var_os("KVARZ_EXTRA_ROMS").map(PathBuf::from) else {
        return;
    };
    let (mut checked, mut blank) = (0, 0);
    let mut stack = vec![dir];
    while let Some(d) = stack.pop() {
        for entry in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "gba") {
                let mut gba = Gba::new(
                    std::fs::read(&path).expect("could not read the ROM"),
                    None,
                    true,
                );
                for _ in 0..120 {
                    gba.run_frame();
                }
                let fb = gba.framebuffer();
                if fb.iter().all(|&p| p == fb[0]) {
                    eprintln!("uniform picture: {}", path.display());
                    blank += 1;
                }
                checked += 1;
            }
        }
    }
    eprintln!("checked {checked} ROMs, {blank} of them with an empty screen");
    assert!(blank * 2 <= checked, "most ROMs give an empty screen");
}
