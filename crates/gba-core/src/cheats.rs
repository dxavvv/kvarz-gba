//! Kody oszustw w dwóch formatach, rozpoznawanych po długości linii.
//!
//! **GameShark / Action Replay** „surowe”, już odszyfrowane: dwa słowa 8+8 cyfr, np.
//! `02000100 0000FF00`. Najstarsza cyfra pierwszego słowa wybiera typ, reszta to adres:
//!
//! | Typ | Działanie                        |
//! |-----|----------------------------------|
//! | `0` | zapisz 8 bitów (`000000VV`)      |
//! | `1` | zapisz 16 bitów (`0000VVVV`)     |
//! | `2` | zapisz 32 bity (`VVVVVVVV`)      |
//!
//! **CodeBreaker** nieszyfrowane: 8+4 cyfry, np. `82025840 0044` (opis formatu: GBATEK,
//! „GBA Cheat Codes – Codebreaker/Xploder”). Pierwsza cyfra to typ:
//!
//! | Typ | Działanie                                                          |
//! |-----|--------------------------------------------------------------------|
//! | `0`, `1` | kody uruchamiające urządzenie (ID gry, hook) – pomijane       |
//! | `2`, `6`, `E` | 16 bitów: OR, AND, dodawanie                              |
//! | `3`, `8` | zapisz 8 / 16 bitów                                           |
//! | `4` | seria zapisów; druga linia `IIIICCCC SSSS`: krok wartości, ile, krok adresu |
//! | `7`, `A`, `B`, `C`, `F` | warunek dla następnego kodu: =, ≠, >, <, AND ≠ 0       |
//! | `D` | warunek: wciśnięte wszystkie podane przyciski (`D0000020`)          |
//!
//! Typ `5` (lista bajtów) i szyfrowanie (`9`) nie są obsługiwane – zgłaszamy to błędem.
//!
//! Kody są „zamrażane": wykonujemy je co klatkę, więc gra nie zdąży zmienić wartości na dłużej.
//! Pliki tekstowe: jeden kod na linię, komentarze po `#`, `;` lub `//`; separatory (spacja,
//! myślnik) są dowolne.

use crate::bus::Bus;

/// Rejestr przycisków (bit skasowany = wciśnięty).
const KEYINPUT: u32 = 0x0400_0130;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Width {
    Byte,
    Half,
    Word,
}

/// Co zrobić z komórką pamięci.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Write,
    Or,
    And,
    Add,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Test {
    Equal,
    NotEqual,
    /// Porównania ze znakiem.
    Greater,
    Less,
    /// `pamięć AND wartość` jest niezerowe / zerowe.
    AnySet,
    NoneSet,
}

/// Warunek na 16-bitową komórkę pamięci.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Condition {
    pub addr: u32,
    pub value: u16,
    pub test: Test,
}

impl Condition {
    fn holds<B: Bus>(&self, bus: &mut B) -> bool {
        let now = bus.read16(self.addr & !1);
        match self.test {
            Test::Equal => now == self.value,
            Test::NotEqual => now != self.value,
            Test::Greater => (now as i16) > (self.value as i16),
            Test::Less => (now as i16) < (self.value as i16),
            Test::AnySet => now & self.value != 0,
            Test::NoneSet => now & self.value == 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cheat {
    pub addr: u32,
    pub value: u32,
    pub width: Width,
    pub op: Op,
    /// Ile komórek obejmuje kod (zwykle 1, więcej w serii CodeBreakera) i jak rosną.
    pub count: u16,
    pub addr_step: u32,
    pub value_step: u32,
    /// Kod działa tylko, gdy wszystkie są spełnione.
    pub conditions: Vec<Condition>,
}

/// Adres z kodu: pozwalamy tylko na RAM, I/O, paletę, VRAM i OAM – zapis do ROM-u i BIOS-u
/// nic by nie dał.
fn checked_address(first: u32) -> Result<u32, String> {
    let addr = first & 0x0FFF_FFFF;
    if matches!(addr >> 24, 2..=7) {
        Ok(addr)
    } else {
        Err(format!("address {addr:#010x} is outside writable memory"))
    }
}

impl Cheat {
    /// Pojedynczy zapis bez warunków.
    pub fn new(addr: u32, value: u32, width: Width) -> Cheat {
        Cheat {
            addr,
            value,
            width,
            op: Op::Write,
            count: 1,
            addr_step: 0,
            value_step: 0,
            conditions: Vec::new(),
        }
    }

    /// Dekoduje parę słów GameShark / Action Replay (adres z typem, wartość).
    pub fn decode(first: u32, second: u32) -> Result<Cheat, String> {
        let addr = checked_address(first)?;
        match first >> 28 {
            0 => Ok(Cheat::new(addr, second & 0xFF, Width::Byte)),
            1 => Ok(Cheat::new(addr, second & 0xFFFF, Width::Half)),
            2 => Ok(Cheat::new(addr, second, Width::Word)),
            t => Err(format!("unsupported code type: {t:X}")),
        }
    }

    /// Wykonuje kod (jeśli spełnione są jego warunki).
    pub fn apply<B: Bus>(&self, bus: &mut B) {
        if !self.conditions.iter().all(|c| c.holds(bus)) {
            return;
        }
        let (mut addr, mut value) = (self.addr, self.value);
        for _ in 0..self.count {
            match self.width {
                Width::Byte => {
                    let v = self.combine(value, || bus.read8(addr).into());
                    bus.write8(addr, v as u8);
                }
                Width::Half => {
                    let v = self.combine(value, || bus.read16(addr & !1).into());
                    bus.write16(addr & !1, v as u16);
                }
                Width::Word => {
                    let v = self.combine(value, || bus.read32(addr & !3));
                    bus.write32(addr & !3, v);
                }
            }
            addr = addr.wrapping_add(self.addr_step);
            value = value.wrapping_add(self.value_step);
        }
    }

    /// Nowa zawartość komórki; starą czytamy tylko wtedy, gdy jest potrzebna.
    fn combine(&self, value: u32, old: impl FnOnce() -> u32) -> u32 {
        match self.op {
            Op::Write => value,
            Op::Or => old() | value,
            Op::And => old() & value,
            Op::Add => old().wrapping_add(value),
        }
    }
}

/// Stan parsera: kody CodeBreakera potrafią zajmować kilka linii.
#[derive(Default)]
struct Parser {
    cheats: Vec<Cheat>,
    /// Warunki czekające na kod, i linia ostatniego z nich.
    conditions: Vec<Condition>,
    condition_line: usize,
    /// Pierwsza linia serii (typ 4) czekająca na parametry, i jej numer.
    series: Option<(Cheat, usize)>,
}

impl Parser {
    fn push(&mut self, mut cheat: Cheat) {
        cheat.conditions = std::mem::take(&mut self.conditions);
        self.cheats.push(cheat);
    }

    /// Jedna linia: `digits` to 16 (GameShark) albo 12 (CodeBreaker) cyfr szesnastkowych.
    fn line(&mut self, number: usize, digits: &str) -> Result<(), String> {
        let hex = |s: &str| u32::from_str_radix(s, 16).map_err(|e| e.to_string());
        let (first, second) = (hex(&digits[..8])?, hex(&digits[8..])?);
        let code_breaker = digits.len() == 12;

        if let Some((mut cheat, _)) = self.series.take() {
            if !code_breaker {
                return Err("expected the second line of the type 4 code (8+4 hex digits)".into());
            }
            cheat.value_step = first >> 16;
            cheat.count = first as u16;
            cheat.addr_step = second;
            // Koniec serii też musi leżeć w dozwolonej pamięci – inaczej literówka w kroku
            // mogłaby np. nadpisać zapis gry.
            let steps = u64::from(cheat.count.saturating_sub(1));
            if u64::from(cheat.addr) + steps * u64::from(cheat.addr_step) >= 0x0800_0000 {
                return Err("the type 4 series runs outside writable memory".into());
            }
            self.push(cheat);
            return Ok(());
        }
        if !code_breaker {
            let cheat = Cheat::decode(first, second)?;
            self.push(cheat);
            return Ok(());
        }

        let value = second as u16;
        let kind = first >> 28;
        match kind {
            0 | 1 => {}
            2 | 3 | 6 | 8 | 0xE => {
                let addr = checked_address(first)?;
                let (value, width) = match kind {
                    3 => (second & 0xFF, Width::Byte),
                    _ => (second, Width::Half),
                };
                let mut cheat = Cheat::new(addr, value, width);
                cheat.op = match kind {
                    2 => Op::Or,
                    6 => Op::And,
                    0xE => Op::Add,
                    _ => Op::Write,
                };
                self.push(cheat);
            }
            4 => {
                let addr = checked_address(first)?;
                self.series = Some((Cheat::new(addr, second, Width::Half), number));
            }
            7 | 0xA | 0xB | 0xC | 0xF => {
                let test = match kind {
                    7 => Test::Equal,
                    0xA => Test::NotEqual,
                    0xB => Test::Greater,
                    0xC => Test::Less,
                    _ => Test::AnySet,
                };
                let addr = checked_address(first)?;
                self.conditions.push(Condition { addr, value, test });
                self.condition_line = number;
            }
            0xD if first == 0xD000_0020 => {
                self.conditions.push(Condition {
                    addr: KEYINPUT,
                    value,
                    test: Test::NoneSet,
                });
                self.condition_line = number;
            }
            9 => return Err("encrypted CodeBreaker codes (type 9) aren't supported".into()),
            _ => return Err(format!("unsupported code type: {kind:X}")),
        }
        Ok(())
    }

    fn finish(self) -> Result<Vec<Cheat>, String> {
        if let Some((_, line)) = self.series {
            return Err(format!("line {line}: the type 4 code needs a second line"));
        }
        if !self.conditions.is_empty() {
            return Err(format!(
                "line {}: a condition needs a code after it",
                self.condition_line
            ));
        }
        Ok(self.cheats)
    }
}

/// Parsuje tekst z kodami. Błąd zawiera numer linii.
pub fn parse(text: &str) -> Result<Vec<Cheat>, String> {
    // Notatnik potrafi zapisać plik ze znacznikiem BOM na początku.
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut parser = Parser::default();
    for (n, line) in text.lines().enumerate() {
        let code = line.split(['#', ';']).next().unwrap_or("");
        let code = code.split("//").next().unwrap_or("");
        let digits: String = code
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '-')
            .collect();
        if digits.is_empty() {
            continue;
        }
        if !matches!(digits.len(), 12 | 16) || !digits.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(format!(
                "line {}: expected 8+8 or 8+4 hex digits, found \"{}\"",
                n + 1,
                code.trim()
            ));
        }
        parser
            .line(n + 1, &digits)
            .map_err(|e| format!("line {}: {e}", n + 1))?;
    }
    parser.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::FlatBus;

    /// Pamięć testowa: `FlatBus` maskuje adresy, więc kody z RAM-u trafiają w niski obszar.
    fn run(text: &str, bus: &mut FlatBus) {
        for cheat in parse(text).unwrap() {
            cheat.apply(bus);
        }
    }

    #[test]
    fn parses_all_widths_with_comments_and_separators() {
        let text =
            "# życia\n02000100 000000FF\n12000102-0000BEEF ; hp\n\n22000104 DEADBEEF // word\n";
        let c = parse(text).unwrap();
        assert_eq!(
            c,
            [
                Cheat::new(0x0200_0100, 0xFF, Width::Byte),
                Cheat::new(0x0200_0102, 0xBEEF, Width::Half),
                Cheat::new(0x0200_0104, 0xDEAD_BEEF, Width::Word),
            ]
        );
    }

    #[test]
    fn byte_order_mark_is_ignored() {
        assert_eq!(parse("\u{feff}02000100 000000FF\r\n").unwrap().len(), 1);
    }

    #[test]
    fn rejects_bad_lines_with_line_number() {
        assert!(
            parse("02000100 000000FF\nXYZ\n")
                .unwrap_err()
                .starts_with("line 2")
        );
        assert!(parse("32000100 00000001").unwrap_err().contains("type"));
        assert!(parse("08000000 00000001").unwrap_err().contains("writable"));
        assert!(parse("88000000 0001").unwrap_err().contains("writable"));
        assert!(parse("52000100 0004").unwrap_err().contains("type: 5"));
        assert!(parse("9ABCDEF0 1234").unwrap_err().contains("encrypted"));
        assert!(parse("D0000021 0001").unwrap_err().contains("type: D"));
        assert!(
            parse("72000100 0001\n")
                .unwrap_err()
                .starts_with("line 1: a condition")
        );
        assert!(
            parse("42000100 0001")
                .unwrap_err()
                .contains("needs a second line")
        );
        assert!(
            parse("47FF0000 0001\n00000003 8000")
                .unwrap_err()
                .contains("runs outside")
        );
        assert!(parse("47FF0000 0001\n00000002 8000").is_ok());
        assert!(
            parse("42000100 0001\n02000100 000000FF")
                .unwrap_err()
                .starts_with("line 2")
        );
    }

    #[test]
    fn apply_writes_value_with_requested_width() {
        let mut bus = FlatBus::new(0x1000);
        bus.write32(0x100, 0x1122_3344);
        Cheat::new(0x0200_0101, 0xAA, Width::Byte).apply(&mut bus);
        assert_eq!(bus.read32(0x100), 0x1122_AA44);
        Cheat::new(0x0200_0100, 0xBEEF, Width::Half).apply(&mut bus);
        assert_eq!(bus.read16(0x100), 0xBEEF);
    }

    #[test]
    fn code_breaker_writes_and_skips_enable_codes() {
        let mut bus = FlatBus::new(0x1000);
        let text = "000014D1 000A\n10044EC8 0007\n32000100 00AB\n82000102 1234\n";
        assert_eq!(parse(text).unwrap().len(), 2, "kody uruchamiające odpadają");
        run(text, &mut bus);
        assert_eq!(bus.read32(0x100), 0x1234_00AB);
    }

    #[test]
    fn code_breaker_modifies_the_current_value() {
        let mut bus = FlatBus::new(0x1000);
        bus.write16(0x100, 0x00F0);
        run("22000100 000F", &mut bus);
        assert_eq!(bus.read16(0x100), 0x00FF);
        run("62000100 0F0F", &mut bus);
        assert_eq!(bus.read16(0x100), 0x000F);
        run("E2000100 0001", &mut bus);
        assert_eq!(bus.read16(0x100), 0x0010);
        run("E2000100 FFFF", &mut bus);
        assert_eq!(bus.read16(0x100), 0x000F, "dodanie FFFF to odjęcie 1");
    }

    #[test]
    fn code_breaker_series_steps_value_and_address() {
        let mut bus = FlatBus::new(0x1000);
        // 3 zapisy od 0x100 co 4 bajty, wartości 10, 12, 14.
        run("42000100 0010\n00020003 0004", &mut bus);
        assert_eq!(bus.read16(0x100), 0x10);
        assert_eq!(bus.read16(0x104), 0x12);
        assert_eq!(bus.read16(0x108), 0x14);
        assert_eq!(bus.read16(0x10C), 0);
        assert_eq!(bus.read16(0x102), 0);
    }

    #[test]
    fn code_breaker_conditions_guard_only_the_next_code() {
        // (typ, wartość w pamięci, argument, czy spełniony)
        for (kind, memory, argument, expected) in [
            (0x7, 5, 5, true),
            (0x7, 5, 6, false),
            (0xA, 5, 6, true),
            (0xA, 5, 5, false),
            (0xB, 5, 4, true),
            (0xB, 0xFFFF, 0, false),
            (0xC, 0xFFFF, 0, true),
            (0xC, 5, 4, false),
            (0xF, 0b0110, 0b0100, true),
            (0xF, 0b0110, 0b1001, false),
        ] {
            let mut bus = FlatBus::new(0x1000);
            bus.write16(0x100, memory);
            run(
                &format!("{kind:X}2000100 {argument:04X}\n82000200 0001\n82000202 0001"),
                &mut bus,
            );
            assert_eq!(bus.read16(0x200), u16::from(expected), "typ {kind:X}");
            assert_eq!(bus.read16(0x202), 1, "kolejny kod działa zawsze");
        }
    }

    #[test]
    fn code_breaker_conditions_stack_and_cover_a_whole_series() {
        let text = "72000100 0001\n72000102 0002\n42000200 0007\n00000002 0002";
        let mut bus = FlatBus::new(0x1000);
        bus.write16(0x100, 1);
        run(text, &mut bus);
        assert_eq!(bus.read32(0x200), 0, "drugi warunek niespełniony");
        bus.write16(0x102, 2);
        run(text, &mut bus);
        assert_eq!(bus.read32(0x200), 0x0007_0007);
    }

    #[test]
    fn code_breaker_key_condition_needs_all_listed_buttons() {
        let mut bus = FlatBus::new(0x1000);
        let keys = KEYINPUT & 0xFFF;
        // Przyciski L (bit 9) i R (bit 8); bit skasowany = wciśnięty.
        let text = "D0000020 0300\n82000200 0001";
        bus.write16(keys, 0x03FF & !0x0100);
        run(text, &mut bus);
        assert_eq!(bus.read16(0x200), 0, "tylko R");
        bus.write16(keys, 0x03FF & !0x0300);
        run(text, &mut bus);
        assert_eq!(bus.read16(0x200), 1);
    }
}
