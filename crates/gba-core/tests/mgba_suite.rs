//! Wyniki `mgba-emu/suite` (licencja MIT, pobierane osobno) jako zapora przed regresjami.
//!
//! Ustaw `KVARZ_MGBA_SUITE` na plik `suite.gba` i uruchom
//! `cargo test --release -p gba-core --test mgba_suite -- --nocapture`. Bez zmiennej test jest
//! pomijany. Test sam klika menu, czeka na licznik „zaliczone/wszystkie” w nagłówku ekranu
//! i porównuje go z progiem: poprawa dokładności powinna podnosić progi, nic nie może ich obniżać.

use gba_core::Gba;
use gba_core::gba::key;

/// Sekcje w kolejności z menu i minimalna liczba zaliczonych testów. Ostatnia pozycja menu
/// (testy wideo) jest czysto wizualna, więc jej tu nie ma.
const SECTIONS: [(&str, u32); 13] = [
    ("Memory", 1552),
    ("I/O read", 130),
    ("Timing", 1704),
    ("Timer count-up", 822),
    ("Timer IRQ", 90),
    ("Shifter", 140),
    ("Carry", 93),
    ("Multiply long", 52),
    ("BIOS math", 615),
    ("DMA", 1244),
    ("SIO register R/W", 90),
    ("SIO timing", 8),
    ("Misc. edge case", 6),
];

/// Najdłuższa sekcja kończy się po kilku tysiącach klatek; więcej oznacza zawieszenie.
const FRAME_LIMIT: u32 = 20_000;

/// Wiersz 1 siatki tekstowej ROM-u: mapa kafelków w bloku 1, numer kafelka = ASCII − 32.
fn header(gba: &mut Gba) -> String {
    (0..30)
        .map(|col| {
            let addr = 0x0600_0800 + (32 + col) * 2;
            let entry = (gba.peek32(addr & !3) >> ((addr & 2) * 8)) & 0x3FF;
            char::from_u32(entry + 32).unwrap_or(' ')
        })
        .collect()
}

/// Uruchamia sekcję o numerze `index` i zwraca (zaliczone, wszystkie).
fn run_section(rom: Vec<u8>, index: u32) -> Option<(u32, u32)> {
    let mut gba = Gba::new(rom, None, true);
    let select_at = 60 + 8 * index;
    for frame in 0..FRAME_LIMIT {
        let down = (0..index).any(|k| (40 + 8 * k..43 + 8 * k).contains(&frame));
        let select = (select_at..select_at + 3).contains(&frame);
        gba.set_keys(if down { key::DOWN } else { 0 } | if select { key::A } else { 0 });
        gba.run_frame();
        if frame > select_at + 10 && frame % 20 == 0 {
            let line = header(&mut gba);
            let score = line.split_whitespace().last().and_then(|word| {
                let (passes, total) = word.split_once('/')?;
                Some((passes.parse().ok()?, total.parse().ok()?))
            });
            // Nazwy typu „I/O read” też mają ukośnik, ale nie dwie liczby.
            if score.is_some() {
                return score;
            }
        }
    }
    None
}

#[test]
fn mgba_suite_scores_do_not_regress() {
    let Some(path) = std::env::var_os("KVARZ_MGBA_SUITE") else {
        eprintln!("pominięto: brak KVARZ_MGBA_SUITE");
        return;
    };
    let rom = std::fs::read(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
    let scores: Vec<Option<(u32, u32)>> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..SECTIONS.len() as u32)
            .map(|i| {
                let rom = rom.clone();
                scope.spawn(move || run_section(rom, i))
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });

    let mut failed = Vec::new();
    let (mut passed_sum, mut total_sum) = (0, 0);
    for ((name, minimum), score) in SECTIONS.iter().zip(scores) {
        match score {
            Some((passes, total)) => {
                println!("{name:18} {passes:5}/{total}");
                passed_sum += passes;
                total_sum += total;
                if passes < *minimum {
                    failed.push(format!("{name}: {passes} < {minimum}"));
                }
            }
            None => failed.push(format!("{name}: brak wyniku")),
        }
    }
    println!("{:18} {passed_sum:5}/{total_sum}", "razem");
    assert!(failed.is_empty(), "regresje: {failed:?}");
}
