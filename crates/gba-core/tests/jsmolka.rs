//! Testy zgodności na ROM-ach `jsmolka/gba-tests` (licencja MIT, pobierane osobno).
//!
//! Ustaw `KVARZ_TEST_ROMS` na katalog z klonem repozytorium, np.
//! `git clone https://github.com/jsmolka/gba-tests` i
//! `KVARZ_TEST_ROMS=./gba-tests cargo test -p gba-core --test jsmolka -- --nocapture`.
//! Bez zmiennej testy są pomijane. Wynik: R12 == 0 po zakończeniu = wszystkie testy
//! zaliczone, w przeciwnym razie R12 zawiera numer pierwszego nieudanego.

use std::path::PathBuf;

use gba_core::Gba;

fn rom_dir() -> Option<PathBuf> {
    std::env::var_os("KVARZ_TEST_ROMS").map(PathBuf::from)
}

/// Wynik uruchomienia ROM-u testowego.
struct Outcome {
    r12: u32,
    /// PC po zakończeniu: ROM testowy kończy w pętli `idle: b idle`.
    pc: u32,
    /// `true`, jeśli PC nie zmienił się przez dodatkowe klatki (CPU siedzi w pętli końcowej).
    parked: bool,
    frame: Vec<u32>,
}

/// Uruchamia ROM przez `frames` klatek (+2 klatki kontrolne, czy CPU stoi w pętli końcowej).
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

/// R12 == 0 jest też stanem początkowym, więc samo to nic nie dowodzi – wymagamy
/// jeszcze, by CPU dotarł do pętli końcowej w ROM-ie (testy nie wyszły w las).
fn expect_pass(relative: &str, frames: usize) {
    match run_rom(relative, frames) {
        None => eprintln!("pominięto {relative}: brak KVARZ_TEST_ROMS"),
        Some(o) => {
            assert_eq!(o.r12, 0, "{relative}: pierwszy nieudany test = {}", o.r12);
            // Pętla końcowa leży w ROM-ie; `nes.gba` kopiuje się najpierw do VRAM (0x06…).
            let region = o.pc >> 24;
            assert!(
                matches!(region, 6 | 8 | 9) && o.parked,
                "{relative}: CPU nie zakończył testów (PC = {:#010x})",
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
    // nes.gba sprawdza m.in. wykonywanie kodu z VRAM i model potoku.
    expect_pass("nes/nes.gba", 240);
}

#[test]
fn ppu_demos_draw_something() {
    for rom in ["ppu/hello.gba", "ppu/stripes.gba", "ppu/shades.gba"] {
        if let Some(o) = run_rom(rom, 10) {
            assert!(
                o.frame.iter().any(|&p| p != o.frame[0]),
                "{rom}: obraz jest jednolity"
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
    // bios.gba sprawdza funkcje BIOS-u (HLE) oraz ochronę odczytu BIOS-u.
    expect_pass("bios/bios.gba", 240);
}

/// Save state na prawdziwych ROM-ach (różne typy pamięci zapisu): po wczytaniu stanu
/// emulacja musi przebiec bit w bit tak samo jak za pierwszym razem.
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
            "{rom}: stan po wczytaniu się rozjechał"
        );
    }
}

/// Test dymny: każdy ROM z `KVARZ_EXTRA_ROMS` (np. dema PeterLemon/GBA) ma przejść 120 klatek
/// bez paniki. Demka dźwiękowe mogą mieć pusty ekran, więc jednolite obrazy tylko raportujemy,
/// a test oblewamy dopiero, gdy jest ich większość (wtedy rdzeń coś psuje globalnie).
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
                let mut gba = Gba::new(std::fs::read(&path).expect("odczyt ROM-u"), None, true);
                for _ in 0..120 {
                    gba.run_frame();
                }
                let fb = gba.framebuffer();
                if fb.iter().all(|&p| p == fb[0]) {
                    eprintln!("jednolity obraz: {}", path.display());
                    blank += 1;
                }
                checked += 1;
            }
        }
    }
    eprintln!("sprawdzono {checked} ROM-ów, w tym {blank} z pustym ekranem");
    assert!(blank * 2 <= checked, "większość ROM-ów daje pusty ekran");
}
