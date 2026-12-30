//! Kody GameShark v1/v2 i Pro Action Replay v3: odszyfrowanie, rozpoznanie urządzenia i znaczenie
//! poszczególnych typów (GBATEK, „GBA Cheat Codes – Gameshark/Action Replay V1/V2” oraz
//! „Pro Action Replay V3”).
//!
//! Oba urządzenia szyfrują linię tym samym algorytmem (TEA), różnią się tylko ziarnami. Linia nie
//! mówi, skąd pochodzi, więc próbujemy po kolei i bierzemy to odczytanie, które ma sens: adres
//! w istniejącej pamięci i znany typ. Dla przypadkowych bitów to bardzo mało prawdopodobne.

use super::{Cheat, Condition, Guard, Op, Parser, Pending, Test, Width};

const GAMESHARK_SEEDS: [u32; 4] = [0x09F4_FBBD, 0x9681_884A, 0x3520_27E9, 0xF3DE_E5A7];
const ACTION_REPLAY_SEEDS: [u32; 4] = [0x7AA9_648F, 0x7FAE_6994, 0xC0EF_AAD5, 0x4271_2C57];

/// Drugie słowo linii z kodem gry („enable code”, oba urządzenia).
const GAME_ID: u32 = 0x001D_C0DE;
/// Zmiana ziaren szyfru; wymaga tablic z samego urządzenia.
const RESEED: u32 = 0xDEAD_FACE;

fn decrypt(mut a: u32, mut v: u32, seeds: [u32; 4]) -> (u32, u32) {
    let [s0, s1, s2, s3] = seeds;
    let mix = |x: u32, sum: u32, left: u32, right: u32| {
        (x << 4).wrapping_add(left) ^ x.wrapping_add(sum) ^ (x >> 5).wrapping_add(right)
    };
    for round in (1..=32u32).rev() {
        let sum = round.wrapping_mul(0x9E37_79B9);
        v = v.wrapping_sub(mix(a, sum, s2, s3));
        a = a.wrapping_sub(mix(v, sum, s0, s1));
    }
    (a, v)
}

/// Czy adres trafia w pamięć, która naprawdę istnieje (bez luster).
pub(super) fn in_memory(addr: u32) -> bool {
    let size = match addr >> 24 {
        2 => 0x4_0000,
        3 => 0x8000,
        4 | 5 | 7 => 0x400,
        6 => 0x1_8000,
        _ => return false,
    };
    addr & 0x00FF_FFFF < size
}

/// Adres w zapisie Action Replay: cyfra regionu i 20 bitów przesunięcia (`a0aaaaa`).
fn ar_address(field: u32) -> u32 {
    (field & 0x00F0_0000) << 4 | field & 0x000F_FFFF
}

fn plausible_gameshark(a: u32, v: u32) -> bool {
    let low = a & 0x0FFF_FFFF;
    if v == GAME_ID || a == RESEED {
        return true;
    }
    match a >> 28 {
        0..=2 => in_memory(low),
        3 => a >> 16 == 0x3000,
        6 => a >> 24 == 0x60 && v & 0x0FFF_0000 == 0,
        8 => a == 0x80F0_0000 || (matches!(a >> 20 & 0xF, 1 | 2) && v <= 0xFFFF),
        0xD => in_memory(low) && v <= 0xFFFF,
        0xE => a >> 24 == 0xE0 && in_memory(v),
        0xF => low >> 25 == 4 && v & !0x0F0F == 0,
        _ => false,
    }
}

fn plausible_action_replay(a: u32, v: u32) -> bool {
    if v == GAME_ID || a == RESEED {
        return true;
    }
    if a == 0 {
        return match v >> 24 {
            0x00 => v == 0,
            0x40 | 0x60 => v & 0x00FF_FFFF == 0,
            0x08 => v & 0x00FF_00FF == 0,
            0x10 | 0x12 | 0x14 | 0x80 | 0x82 | 0x84 => in_memory(ar_address(v)),
            0x18 | 0x1A | 0x1C | 0x1E => true,
            _ => false,
        };
    }
    match a >> 24 {
        0xC4 | 0xC5 => v <= 0xFFFF,
        0xC6 | 0xC7 => a & 0x00FF_FFFF < 0x800,
        top => top & 1 == 0 && top >> 1 & 3 != 3 && in_memory(ar_address(a)),
    }
}

impl Parser {
    /// Linia 8+8 cyfr, która nie jest drugą linią dłuższego kodu.
    pub(super) fn device_line(&mut self, number: usize, a: u32, v: u32) -> Result<(), String> {
        // Już odszyfrowane kody GameShark – tak jak dotąd.
        if plausible_gameshark(a, v) {
            return self.gameshark(number, a, v);
        }
        let (ga, gv) = decrypt(a, v, GAMESHARK_SEEDS);
        if plausible_gameshark(ga, gv) {
            return self.gameshark(number, ga, gv);
        }
        let (ra, rv) = decrypt(a, v, ACTION_REPLAY_SEEDS);
        if plausible_action_replay(ra, rv) {
            return self.action_replay(number, ra, rv);
        }
        // Ani to, ani to: zwykły błąd dla surowego kodu (literówka albo nieznany format).
        let cheat = Cheat::decode(a, v)?;
        if !in_memory(cheat.addr) {
            return Err(format!(
                "address {:#010x} is outside writable memory",
                cheat.addr
            ));
        }
        self.push(cheat);
        Ok(())
    }

    fn gameshark(&mut self, number: usize, a: u32, v: u32) -> Result<(), String> {
        if v == GAME_ID {
            return Ok(());
        }
        if a == RESEED {
            return Err("DEADFACE codes (new encryption seeds) aren't supported".into());
        }
        match a >> 28 {
            // Hook procedury kodów i przycisk na urządzeniu – tu nie mają zastosowania.
            8 | 0xF => {}
            0xD => self.guard(
                number,
                Condition::half(a & 0x0FFF_FFFF, v, Test::Equal),
                Some(1),
            ),
            0xE => {
                let condition = Condition::half(v, a & 0xFFFF, Test::Equal);
                self.guard(number, condition, Some(a >> 16 & 0xFF));
            }
            3 => return Err("multi-address codes (type 3) aren't supported".into()),
            // `60aaaaaa y000xxxx`: łatka ROM-u (`y` mówi tylko, kiedy urządzenie ją włączało).
            6 if a >> 24 == 0x60 => self.rom_patch(a, v)?,
            _ => {
                let cheat = Cheat::decode(a, v)?;
                self.push(cheat);
            }
        }
        Ok(())
    }

    fn action_replay(&mut self, number: usize, a: u32, v: u32) -> Result<(), String> {
        if v == GAME_ID {
            return Ok(());
        }
        if a == RESEED {
            return Err("DEADFACE codes (new encryption seeds) aren't supported".into());
        }
        if a == 0 {
            match v >> 24 {
                // Koniec listy kodów.
                0x00 => self.guards.clear(),
                // ENDIF i ELSE dotyczą najbliższego warunku blokowego.
                0x40 => {
                    if let Some(i) = self.guards.iter().rposition(|g| g.left.is_none()) {
                        self.guards.remove(i);
                    }
                }
                0x60 => {
                    if let Some(g) = self.guards.iter_mut().rfind(|g| g.left.is_none()) {
                        g.condition.negate = !g.condition.negate;
                    }
                }
                0x08 => {}
                // Kod na przycisk urządzenia: nie mamy takiego, więc druga linia przepada.
                0x10 | 0x12 | 0x14 => self.pending = Some((Pending::Skip, number)),
                0x80 | 0x82 | 0x84 => {
                    let width = match v >> 24 {
                        0x80 => Width::Byte,
                        0x82 => Width::Half,
                        _ => Width::Word,
                    };
                    let addr = ar_address(v);
                    self.pending = Some((Pending::Slide { addr, width }, number));
                }
                // Cztery „gniazda” łatek ROM-u; numer półsłowa w tej linii, wartość w następnej.
                0x18 | 0x1A | 0x1C | 0x1E => {
                    self.pending = Some((Pending::RomPatch { addr: v }, number));
                }
                _ => return Err("unsupported Action Replay code".into()),
            }
            return Ok(());
        }
        let io = 0x0400_0000 | a & 0x00FF_FFFF;
        match a >> 24 {
            // Hook procedury kodów.
            0xC4 | 0xC5 => return Ok(()),
            0xC6 => {
                self.push(Cheat::new(io, v & 0xFFFF, Width::Half));
                return Ok(());
            }
            0xC7 => {
                self.push(Cheat::new(io, v, Width::Word));
                return Ok(());
            }
            _ => {}
        }
        let width = match a >> 25 & 3 {
            0 => Width::Byte,
            1 => Width::Half,
            2 => Width::Word,
            _ => return Err("unsupported Action Replay code".into()),
        };
        let addr = ar_address(a);
        let kind = a >> 30;
        let comparison = a & 0x3800_0000;
        if comparison != 0 {
            let test = match comparison >> 24 {
                0x08 => Test::Equal,
                0x10 => Test::NotEqual,
                0x18 => Test::Less,
                0x20 => Test::Greater,
                0x28 => Test::Below,
                0x30 => Test::Above,
                _ => Test::AnySet,
            };
            let left = match kind {
                0 => Some(1),
                1 => Some(2),
                2 => None,
                _ => return Err("\"turn off all codes\" conditions aren't supported".into()),
            };
            let condition = Condition {
                addr,
                value: v & width.mask(),
                width,
                test,
                negate: false,
            };
            self.guard(number, condition, left);
            return Ok(());
        }
        let cheat = match kind {
            // Zapis; dla 8 i 16 bitów starsza część wartości to liczba powtórzeń.
            0 => {
                let mut cheat = Cheat::new(addr, v & width.mask(), width);
                if width != Width::Word {
                    cheat.count = (v >> (8 * width.bytes())) + 1;
                    cheat.addr_step = width.bytes();
                }
                cheat
            }
            // Przez wskaźnik: starsza część wartości to przesunięcie (w jednostkach zapisu).
            1 => {
                let mut cheat = Cheat::new(addr, v & width.mask(), width);
                cheat.indirect = Some(match width {
                    Width::Word => 0,
                    _ => (v >> (8 * width.bytes())) * width.bytes(),
                });
                cheat
            }
            2 => {
                let mut cheat = Cheat::new(addr, v & width.mask(), width);
                cheat.op = Op::Add;
                cheat
            }
            _ => return Err("unsupported Action Replay code".into()),
        };
        cheat.check_range()?;
        self.push(cheat);
        Ok(())
    }

    /// Druga linia kodu Action Replay. Kody AR rozpoznajemy tylko zaszyfrowane, więc ona też taka jest.
    pub(super) fn second_line(a: u32, v: u32) -> (u32, u32) {
        decrypt(a, v, ACTION_REPLAY_SEEDS)
    }

    pub(super) fn guard(&mut self, line: usize, condition: Condition, left: Option<u32>) {
        if left == Some(0) {
            return;
        }
        self.guards.push(Guard {
            condition,
            left,
            used: false,
            line,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Cheat, Width, parse};
    use super::*;
    use crate::bus::{Bus, FlatBus};

    fn encrypt(a: u32, v: u32, seeds: [u32; 4]) -> String {
        let [s0, s1, s2, s3] = seeds;
        let mix = |x: u32, sum: u32, left: u32, right: u32| {
            (x << 4).wrapping_add(left) ^ x.wrapping_add(sum) ^ (x >> 5).wrapping_add(right)
        };
        let (mut a, mut v) = (a, v);
        for round in 1..=32u32 {
            let sum = round.wrapping_mul(0x9E37_79B9);
            a = a.wrapping_add(mix(v, sum, s0, s1));
            v = v.wrapping_add(mix(a, sum, s2, s3));
        }
        format!("{a:08X} {v:08X}")
    }

    /// Kody Action Replay w postaci, w jakiej się je wpisuje.
    fn ar(lines: &[(u32, u32)]) -> String {
        lines
            .iter()
            .map(|&(a, v)| encrypt(a, v, ACTION_REPLAY_SEEDS) + "\n")
            .collect()
    }

    fn gs(lines: &[(u32, u32)]) -> String {
        lines
            .iter()
            .map(|&(a, v)| encrypt(a, v, GAMESHARK_SEEDS) + "\n")
            .collect()
    }

    fn run(text: &str, bus: &mut FlatBus) {
        for cheat in parse(text).unwrap() {
            cheat.apply(bus);
        }
    }

    /// Niezależne sprawdzenie szyfru: powszechnie publikowany „master code” Pokémon Emerald
    /// odszyfrowuje się do hooka i identyfikatora gry „BPEE”.
    #[test]
    fn published_action_replay_codes_decrypt_to_meaningful_ones() {
        assert_eq!(
            decrypt(0xD8BA_E4D9, 0x4864_DCE5, ACTION_REPLAY_SEEDS),
            (0xC400_05EC, 0x0000_8401)
        );
        assert_eq!(
            decrypt(0xA86C_DBA5, 0x19BA_49B3, ACTION_REPLAY_SEEDS),
            (u32::from_le_bytes(*b"BPEE"), GAME_ID)
        );
        assert_eq!(parse("D8BAE4D9 4864DCE5\nA86CDBA5 19BA49B3"), Ok(vec![]));
        // „Chodzenie przez ściany” (FireRed) to łatka ROM-u: instrukcja Thumb `mov r1, #0`.
        let walls = "509197D3 542975F4\n78DA95DF 44018CB4";
        assert_eq!(
            parse(walls),
            Ok(vec![Cheat::new(0x0805_8E2E, 0x2100, Width::Half)])
        );
        assert!(parse(walls).unwrap()[0].is_rom_patch());
    }

    #[test]
    fn rom_patches_from_both_devices() {
        let patch = [Cheat::new(0x0800_0200, 0xBEEF, Width::Half)];
        assert_eq!(parse(&gs(&[(0x6000_0100, 0x1000_BEEF)])).unwrap(), patch);
        assert_eq!(parse(&ar(&[(0, 0x1A00_0100), (0xBEEF, 0)])).unwrap(), patch);
        let guarded = ar(&[(0x8A20_0100, 5), (0, 0x1800_0100), (1, 0)]);
        assert!(parse(&guarded).unwrap_err().contains("conditional"));
    }

    #[test]
    fn encrypted_and_decrypted_gameshark_codes_mean_the_same() {
        let raw = "02000101 000000AA\n12000102 0000BEEF\n22000104 DEADBEEF";
        let hidden = gs(&[
            (0x0200_0101, 0xAA),
            (0x1200_0102, 0xBEEF),
            (0x2200_0104, 0xDEAD_BEEF),
        ]);
        assert_eq!(parse(&hidden), parse(raw));
        assert_eq!(parse(raw).unwrap().len(), 3);
    }

    #[test]
    fn gameshark_conditions() {
        let mut bus = FlatBus::new(0x1000);
        // D: następny kod; E0zz: następne zz kodów.
        let text = gs(&[
            (0xD200_0100, 5),
            (0x1200_0200, 1),
            (0x1200_0202, 1),
            (0xE002_0006, 0x0200_0100),
            (0x1200_0204, 1),
            (0x1200_0206, 1),
            (0x1200_0208, 1),
        ]);
        bus.write16(0x100, 6);
        run(&text, &mut bus);
        let written: Vec<u16> = (0..5).map(|i| bus.read16(0x200 + i * 2)).collect();
        assert_eq!(written, [0, 1, 1, 1, 1]);
    }

    #[test]
    fn action_replay_writes_fills_pointers_and_adds() {
        let mut bus = FlatBus::new(0x1000);
        // 8 bitów ×3, 16 bitów ×2, 32 bity.
        run(
            &ar(&[(0x0020_0100, 0x02AB), (0x0220_0104, 0x0001_1234)]),
            &mut bus,
        );
        assert_eq!(bus.read32(0x100), 0x00AB_ABAB);
        assert_eq!(bus.read32(0x104), 0x1234_1234);
        run(&ar(&[(0x0420_0108, 0xCAFE_F00D)]), &mut bus);
        assert_eq!(bus.read32(0x108), 0xCAFE_F00D);
        // Wskaźnik pod 0x200 pokazuje na 0x02000300; zapis 16-bitowy dwa półsłowa dalej.
        bus.write32(0x200, 0x0200_0300);
        run(&ar(&[(0x4220_0200, 0x0002_7777)]), &mut bus);
        assert_eq!(bus.read16(0x304), 0x7777);
        // Pusty wskaźnik: nic się nie dzieje.
        bus.write32(0x200, 0);
        run(&ar(&[(0x4420_0200, 0x1111_1111)]), &mut bus);
        assert_eq!(bus.read32(0), 0);
        run(&ar(&[(0x8220_0104, 1)]), &mut bus);
        assert_eq!(bus.read16(0x104), 0x1235);
    }

    #[test]
    fn action_replay_conditions_cover_one_two_or_a_block() {
        let write = |offset: u32| (0x0220_0200 + offset, 1);
        let written =
            |bus: &mut FlatBus| -> Vec<u16> { (0..4).map(|i| bus.read16(0x200 + i * 2)).collect() };
        // Jeśli [0x100] == 5: następny kod / następne dwa (16 bitów: ii = 0x0A, 0x4A).
        for (top, expected) in [(0x0A, [0, 1, 1, 0]), (0x4A, [0, 0, 1, 0])] {
            let mut bus = FlatBus::new(0x1000);
            let text = ar(&[(top << 24 | 0x20_0100, 5), write(0), write(2), write(4)]);
            run(&text, &mut bus);
            assert_eq!(written(&mut bus), expected, "{top:02X}");
        }
        // Blok z ELSE i ENDIF (ii = 0x8A).
        let text = ar(&[
            (0x8A20_0100, 5),
            write(0),
            (0, 0x6000_0000),
            write(2),
            (0, 0x4000_0000),
            write(4),
        ]);
        let mut bus = FlatBus::new(0x1000);
        run(&text, &mut bus);
        assert_eq!(written(&mut bus), [0, 1, 1, 0]);
        let mut bus = FlatBus::new(0x1000);
        bus.write16(0x100, 5);
        run(&text, &mut bus);
        assert_eq!(written(&mut bus), [1, 0, 1, 0]);
    }

    #[test]
    fn action_replay_slide_takes_two_lines() {
        // 3 zapisy 16-bitowe od 0x02000100, co 2 półsłowa, wartość rośnie o 1.
        let text = ar(&[(0, 0x8220_0100), (0x0010, 0x0103_0002)]);
        assert_eq!(parse(&text).unwrap()[0].count, 3);
        let mut bus = FlatBus::new(0x1000);
        run(&text, &mut bus);
        let halves: Vec<u16> = (0..6).map(|i| bus.read16(0x100 + i * 2)).collect();
        assert_eq!(halves, [0x10, 0, 0x11, 0, 0x12, 0]);
        let first_only = ar(&[(0, 0x8220_0100)]);
        assert!(parse(&first_only).unwrap_err().contains("second line"));
    }

    #[test]
    fn action_replay_io_writes_and_ignored_codes() {
        let text = ar(&[
            (0xC600_0130, 0x0123),
            (0x1234_5678, GAME_ID),
            (0, 0x0800_1000),
            (0, 0x1020_0100),
            (0x0000_00FF, 0),
            (0, 0),
        ]);
        assert_eq!(
            parse(&text).unwrap(),
            [Cheat::new(0x0400_0130, 0x0123, Width::Half)]
        );
    }

    /// Cokolwiek ktoś wklei, parser nie może spanikować ani przepuścić serii poza pamięć.
    #[test]
    fn random_lines_never_panic_or_escape_writable_memory() {
        let mut state = 0x2545_F491u32;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state
        };
        let mut accepted = 0;
        for i in 0..100_000 {
            let (a, v) = (next(), next());
            // Na przemian: śmieci, „poprawnie zaszyfrowane” śmieci i dwie linie naraz.
            let text = match i % 3 {
                0 => format!("{a:08X} {v:08X}"),
                1 => ar(&[(a, v), (next(), next())]),
                _ => ar(&[
                    (
                        0,
                        0x8000_0000 | ((a % 3) << 25) | 0x0020_0000 | (v & 0xFFFF),
                    ),
                    (a, v),
                ]),
            };
            for cheat in parse(&text).unwrap_or_default() {
                accepted += 1;
                if cheat.is_rom_patch() {
                    assert!(cheat.addr < 0x0A00_0000, "{text}: {cheat:?}");
                    continue;
                }
                let steps = u64::from(cheat.count.saturating_sub(1));
                let end = u64::from(cheat.addr) + steps * u64::from(cheat.addr_step);
                assert!(
                    (2..=7).contains(&(cheat.addr >> 24)) && end < 0x0800_0000,
                    "{text}: {cheat:?}"
                );
            }
        }
        assert!(
            accepted > 1000,
            "test musi dochodzić do gotowych kodów: {accepted}"
        );
    }

    #[test]
    fn unusable_codes_are_reported() {
        for (lines, expected) in [
            (ar(&[(RESEED, 0x1234)]), "DEADFACE"),
            (gs(&[(RESEED, 0x1234)]), "DEADFACE"),
            (gs(&[(0x3000_0004, 1)]), "type 3"),
            (ar(&[(0x0A20_0100, 1)]), "needs a code after it"),
            // Literówka w zaszyfrowanym kodzie.
            ("D8BAE4D9 4864DCE6".into(), "line 1"),
        ] {
            let error = parse(&lines).unwrap_err();
            assert!(error.contains(expected), "{lines}: {error}");
        }
    }
}
