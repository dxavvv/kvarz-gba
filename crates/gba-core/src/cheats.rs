//! Kody oszustw (GameShark / Action Replay) w formacie „surowym", już odszyfrowanym.
//!
//! Każdy kod to dwa 32-bitowe słowa zapisane szesnastkowo, np. `02000100 0000FF00`.
//! Najstarsza cyfra pierwszego słowa wybiera typ, reszta (28 bitów) to adres:
//!
//! | Typ | Działanie                        |
//! |-----|----------------------------------|
//! | `0` | zapisz 8 bitów (`000000VV`)      |
//! | `1` | zapisz 16 bitów (`0000VVVV`)     |
//! | `2` | zapisz 32 bity (`VVVVVVVV`)      |
//!
//! Kody są „zamrażane": wykonujemy je co klatkę, więc gra nie zdąży zmienić wartości na dłużej.
//! Pliki tekstowe: jeden kod na linię, komentarze po `#`, `;` lub `//`; separatory (spacja,
//! myślnik) są dowolne.

use crate::bus::Bus;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Width {
    Byte,
    Half,
    Word,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cheat {
    pub addr: u32,
    pub value: u32,
    pub width: Width,
}

impl Cheat {
    /// Dekoduje jedną parę słów (adres z typem, wartość).
    pub fn decode(first: u32, second: u32) -> Result<Cheat, String> {
        let addr = first & 0x0FFF_FFFF;
        // Zapis do ROM-u i BIOS-u nic by nie dał; pozwalamy tylko na RAM, paletę, VRAM, OAM i I/O.
        if !matches!(addr >> 24, 2..=7) {
            return Err(format!("address {addr:#010x} is outside writable memory"));
        }
        match first >> 28 {
            0 => Ok(Cheat {
                addr,
                value: second & 0xFF,
                width: Width::Byte,
            }),
            1 => Ok(Cheat {
                addr,
                value: second & 0xFFFF,
                width: Width::Half,
            }),
            2 => Ok(Cheat {
                addr,
                value: second,
                width: Width::Word,
            }),
            t => Err(format!("unsupported code type: {t:X}")),
        }
    }

    /// Wpisuje wartość do pamięci.
    pub fn apply<B: Bus>(&self, bus: &mut B) {
        match self.width {
            Width::Byte => bus.write8(self.addr, self.value as u8),
            Width::Half => bus.write16(self.addr & !1, self.value as u16),
            Width::Word => bus.write32(self.addr & !3, self.value),
        }
    }
}

/// Parsuje tekst z kodami. Błąd zawiera numer linii.
pub fn parse(text: &str) -> Result<Vec<Cheat>, String> {
    // Notatnik potrafi zapisać plik ze znacznikiem BOM na początku.
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut cheats = Vec::new();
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
        if digits.len() != 16 || !digits.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(format!(
                "line {}: expected 16 hex digits, found \"{}\"",
                n + 1,
                code.trim()
            ));
        }
        let first = u32::from_str_radix(&digits[..8], 16).map_err(|e| e.to_string())?;
        let second = u32::from_str_radix(&digits[8..], 16).map_err(|e| e.to_string())?;
        cheats.push(Cheat::decode(first, second).map_err(|e| format!("line {}: {e}", n + 1))?);
    }
    Ok(cheats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::FlatBus;

    #[test]
    fn parses_all_widths_with_comments_and_separators() {
        let text =
            "# życia\n02000100 000000FF\n12000102-0000BEEF ; hp\n\n22000104 DEADBEEF // word\n";
        let c = parse(text).unwrap();
        assert_eq!(c.len(), 3);
        assert_eq!(
            c[0],
            Cheat {
                addr: 0x0200_0100,
                value: 0xFF,
                width: Width::Byte
            }
        );
        assert_eq!(
            c[1],
            Cheat {
                addr: 0x0200_0102,
                value: 0xBEEF,
                width: Width::Half
            }
        );
        assert_eq!(
            c[2],
            Cheat {
                addr: 0x0200_0104,
                value: 0xDEAD_BEEF,
                width: Width::Word
            }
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
    }

    #[test]
    fn apply_writes_value_with_requested_width() {
        let mut bus = FlatBus::new(0x1000);
        // FlatBus maskuje adresy, więc kody z RAM-u trafiają w niski obszar.
        bus.write32(0x100, 0x1122_3344);
        Cheat {
            addr: 0x0200_0101,
            value: 0xAA,
            width: Width::Byte,
        }
        .apply(&mut bus);
        assert_eq!(bus.read32(0x100), 0x1122_AA44);
        Cheat {
            addr: 0x0200_0100,
            value: 0xBEEF,
            width: Width::Half,
        }
        .apply(&mut bus);
        assert_eq!(bus.read16(0x100), 0xBEEF);
    }
}
