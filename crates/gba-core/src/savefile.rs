//! Wczytywanie plików zapisu z innych emulatorów GBA.
//!
//! Zapisy z kartridża GBA to surowy zrzut pamięci (SRAM 32 KiB, Flash 64/128 KiB, EEPROM
//! 512 B / 8 KiB), ale w praktyce pliki różnią się „opakowaniem”:
//!
//! | Źródło                         | Co jest inaczej                                              |
//! |--------------------------------|--------------------------------------------------------------|
//! | mGBA, VBA, Goomba, flashcarty  | surowy zrzut (`.sav`); mGBA dopisuje 16-bajtowy znacznik RTC za danymi (rozmiar + 16) |
//! | No$GBA                         | nagłówek `NocashGbaBackupMediaSavDataFile`, dane opcjonalnie spakowane RLE |
//! | DeSmuME (`.dsv`)               | surowy zrzut z dopisaną stopką tekstową                      |
//! | RetroArch (`.srm`)             | zwykle surowy; rdzenie VBA robią plik 136 KiB (128 KiB + 8 KiB) |
//! | Wypalarki i narzędzia          | zapis dopełniony do 64/128 KiB albo uciety                    |
//!
//! [`parse_container`] zdejmuje opakowanie, [`fit`] dopasowuje rozmiar do układu pamięci gry,
//! a [`guess_kind`] pozwala odgadnąć typ pamięci z rozmiaru pliku, gdy ROM nie ma znacznika SDK.
//!
//! Źródła formatów: układ nagłówka No$GBA – wiki DeSmuME „No gba save format”; znacznik RTC mGBA –
//! `GBASavedataRTCBuffer` w mGBA (`savedata.c`). Wariant 136 KiB (libretro VBA) oraz bajty
//! licznika powtórzeń w RLE No$GBA są przyjęte heurystycznie – bez pliku wzorcowego nie dało
//! się ich zweryfikować.

use crate::cart::SaveKind;

/// Opakowanie, w jakim przyszedł plik zapisu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveFormat {
    /// Zwykły zrzut pamięci (mGBA, VBA, flashcarty…), także z dopisanym znacznikiem RTC.
    Raw,
    /// Plik No$GBA (nagłówek 0x50 bajtów, dane surowe lub spakowane).
    NoCash,
    /// Plik `.dsv` DeSmuME (zrzut + stopka).
    DeSmuMe,
}

impl SaveFormat {
    pub fn name(self) -> &'static str {
        match self {
            SaveFormat::Raw => "raw (.sav/.srm)",
            SaveFormat::NoCash => "No$GBA",
            SaveFormat::DeSmuMe => "DeSmuME (.dsv)",
        }
    }
}

/// Wynik zdjęcia opakowania.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Parsed {
    pub payload: Vec<u8>,
    pub format: SaveFormat,
}

const NOCASH_ID: &[u8] = b"NocashGbaBackupMediaSavDataFile";
const NOCASH_HEADER: usize = 0x50;
const DSV_MARKER: &[u8] =
    b"|<--Snip above here to create a raw sav by excluding this DeSmuME savedata footer:";
/// Plik 136 KiB z rdzeni VBA w RetroArch: 128 KiB (SRAM/Flash) + 8 KiB (EEPROM).
const LIBRETRO_LEN: usize = 0x2_2000;
/// Tyle bajtów za danymi uznajemy za dopisek (znacznik RTC mGBA ma 16 B, narzędzia dodają różne metadane).
const TRAILER_MAX: usize = 0x100;

/// Rozmiar układu pamięci w bajtach (EEPROM: maksymalny, 8 KiB).
pub fn chip_size(kind: SaveKind) -> usize {
    match kind {
        SaveKind::None | SaveKind::Sram => 0x8000,
        SaveKind::Flash64 => 0x1_0000,
        SaveKind::Flash128 => 0x2_0000,
        SaveKind::Eeprom => 0x2000,
    }
}

/// Zdejmuje opakowanie No$GBA / DeSmuME; inne pliki uznaje za surowe.
pub fn parse_container(bytes: &[u8]) -> Parsed {
    if let Some(payload) = parse_nocash(bytes) {
        return Parsed {
            payload,
            format: SaveFormat::NoCash,
        };
    }
    if let Some(pos) = bytes
        .windows(DSV_MARKER.len())
        .position(|w| w == DSV_MARKER)
    {
        return Parsed {
            payload: bytes[..pos].to_vec(),
            format: SaveFormat::DeSmuMe,
        };
    }
    Parsed {
        payload: bytes.to_vec(),
        format: SaveFormat::Raw,
    }
}

fn u32_at(b: &[u8], at: usize) -> usize {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]) as usize
}

fn parse_nocash(b: &[u8]) -> Option<Vec<u8>> {
    if b.len() < NOCASH_HEADER || !b.starts_with(NOCASH_ID) || b[0x1F] != 0x1A {
        return None;
    }
    let method = u32_at(b, 0x44);
    let (size_a, size_b) = (u32_at(b, 0x48), u32_at(b, 0x4C));
    Some(if method == 0 {
        // 0x48 = rozmiar danych, 0x4C = początek danych w pliku (zwykle 0x50).
        let start = if (NOCASH_HEADER..=b.len()).contains(&size_b) {
            size_b
        } else {
            NOCASH_HEADER
        };
        let end = start.saturating_add(size_a).min(b.len());
        b[start..end].to_vec()
    } else {
        // 0x48 = rozmiar spakowany, 0x4C = rozmiar po rozpakowaniu.
        let end = NOCASH_HEADER.saturating_add(size_a).min(b.len());
        unpack_rle(&b[NOCASH_HEADER..end], size_b)
    })
}

/// Rozpakowuje RLE No$GBA: `xx>0x80 yy` = `yy` × (xx−0x80); `0x80 yy lo hi` = `yy` × (lo|hi<<8);
/// `xx<0x80 …` = kopia kolejnych `xx` bajtów; `0` kończy strumień.
fn unpack_rle(d: &[u8], limit: usize) -> Vec<u8> {
    let limit = limit.min(1 << 24);
    let mut out = Vec::with_capacity(limit.min(0x2_0000));
    let mut i = 0;
    while i < d.len() && out.len() < limit {
        let x = d[i];
        i += 1;
        match x {
            0 => break,
            0x81..=0xFF => {
                let Some(&y) = d.get(i) else { break };
                i += 1;
                out.resize(out.len() + (x - 0x80) as usize, y);
            }
            0x80 => {
                let Some(chunk) = d.get(i..i + 3) else { break };
                i += 3;
                out.resize(
                    out.len() + (chunk[1] as usize | (chunk[2] as usize) << 8),
                    chunk[0],
                );
            }
            n => {
                let end = (i + n as usize).min(d.len());
                out.extend_from_slice(&d[i..end]);
                i = end;
            }
        }
    }
    out.truncate(limit);
    out
}

/// Odgaduje typ pamięci z rozmiaru surowego zapisu (z tolerancją na dopisek RTC).
/// Zwraca `None`, gdy rozmiar nie pasuje do żadnego znanego układu.
pub fn guess_kind(len: usize) -> Option<SaveKind> {
    let near = |size: usize| (size..=size + TRAILER_MAX).contains(&len);
    if near(0x200) || near(0x2000) {
        Some(SaveKind::Eeprom)
    } else if near(0x8000) {
        Some(SaveKind::Sram)
    } else if near(0x1_0000) {
        Some(SaveKind::Flash64)
    } else if near(0x2_0000) {
        Some(SaveKind::Flash128)
    } else {
        None
    }
}

fn is_blank(d: &[u8]) -> bool {
    d.iter().all(|&b| b == 0xFF) || d.iter().all(|&b| b == 0x00)
}

/// Dopasowuje dane zapisu do układu `kind`: ucina dopiski (RTC) i dopełnienie wypalarek, a za
/// krótkie pliki uzupełnia wartością 0xFF (stan wyczyszczonej pamięci).
pub fn fit(payload: &[u8], kind: SaveKind) -> Vec<u8> {
    let n = chip_size(kind);
    let mut src = payload;
    if payload.len() == LIBRETRO_LEN {
        // Rdzenie VBA: pamięć główna z przodu, EEPROM (8 KiB) na końcu – bierzemy tę część, która ma dane.
        let (head, tail) = payload.split_at(0x2_0000);
        src = if kind == SaveKind::Eeprom && !is_blank(tail) {
            tail
        } else {
            head
        };
    }
    // EEPROM bywa zapisywany jako 512 B; zostawiamy tę długość, jeśli plik jest taki albo ma dopisek.
    let n = if kind == SaveKind::Eeprom && (0x200..=0x200 + TRAILER_MAX).contains(&src.len()) {
        0x200
    } else {
        n
    };
    let mut out = vec![0xFF; n];
    let m = src.len().min(n);
    out[..m].copy_from_slice(&src[..m]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nocash(method: u32, a: u32, b: u32, body: &[u8]) -> Vec<u8> {
        let mut f = vec![0u8; NOCASH_HEADER];
        f[..NOCASH_ID.len()].copy_from_slice(NOCASH_ID);
        f[0x1F] = 0x1A;
        f[0x40..0x44].copy_from_slice(b"SRAM");
        f[0x44..0x48].copy_from_slice(&method.to_le_bytes());
        f[0x48..0x4C].copy_from_slice(&a.to_le_bytes());
        f[0x4C..0x50].copy_from_slice(&b.to_le_bytes());
        f.extend_from_slice(body);
        f
    }

    #[test]
    fn raw_files_pass_through_unchanged() {
        let p = parse_container(&[1, 2, 3]);
        assert_eq!(p.format, SaveFormat::Raw);
        assert_eq!(p.payload, [1, 2, 3]);
    }

    #[test]
    fn nocash_uncompressed_payload_is_extracted() {
        let f = nocash(0, 4, 0x50, &[9, 8, 7, 6, 0xAA, 0xAA]); // rozmiar 4 – reszta to śmieci
        let p = parse_container(&f);
        assert_eq!(p.format, SaveFormat::NoCash);
        assert_eq!(p.payload, [9, 8, 7, 6]);
    }

    #[test]
    fn nocash_compressed_payload_is_unpacked() {
        // 0x83 0xFF → 3×0xFF; 0x02 'A' 'B' → kopia; 0x80 0x00 lo hi → 5×0x00; koniec.
        let body = [0x83, 0xFF, 0x02, b'A', b'B', 0x80, 0x00, 0x05, 0x00, 0x00];
        let f = nocash(1, body.len() as u32, 10, &body);
        let p = parse_container(&f);
        assert_eq!(p.format, SaveFormat::NoCash);
        assert_eq!(p.payload, [0xFF, 0xFF, 0xFF, b'A', b'B', 0, 0, 0, 0, 0]);
    }

    #[test]
    fn nocash_truncated_or_hostile_files_do_not_panic() {
        // Zadeklarowany rozmiar większy niż plik, urwany strumień RLE i ogromny „rozmiar po rozpakowaniu”.
        let f = nocash(0, 0xFFFF_FFF0, 0x50, &[1, 2, 3]);
        assert_eq!(parse_container(&f).payload, [1, 2, 3]);
        let f = nocash(1, 3, 0xFFFF_FFFF, &[0x80, 0xFF]);
        assert!(parse_container(&f).payload.is_empty());
        let f = nocash(1, 0x100, 0xFFFF_FFFF, &[0xFF, 0xAB]); // 127 bajtów 0xAB i koniec danych
        assert_eq!(parse_container(&f).payload.len(), 0x7F);
    }

    #[test]
    fn desmume_footer_is_cut_off() {
        let mut f = vec![5u8; 0x8000];
        f.extend_from_slice(DSV_MARKER);
        f.extend_from_slice(b"\0\0\0\0|-DESMUME SAVE-|");
        let p = parse_container(&f);
        assert_eq!(p.format, SaveFormat::DeSmuMe);
        assert_eq!(p.payload.len(), 0x8000);
    }

    #[test]
    fn kind_is_guessed_from_size_including_rtc_trailer() {
        assert_eq!(guess_kind(0x200), Some(SaveKind::Eeprom));
        assert_eq!(guess_kind(0x2000), Some(SaveKind::Eeprom));
        assert_eq!(guess_kind(0x8000), Some(SaveKind::Sram));
        assert_eq!(
            guess_kind(0x8010),
            Some(SaveKind::Sram),
            "SRAM + RTC (mGBA)"
        );
        assert_eq!(guess_kind(0x1_0000), Some(SaveKind::Flash64));
        assert_eq!(
            guess_kind(0x2_0010),
            Some(SaveKind::Flash128),
            "Flash 1M + RTC (mGBA)"
        );
        assert_eq!(guess_kind(12345), None);
    }

    #[test]
    fn fit_trims_trailers_and_padding_and_fills_short_files() {
        let sram = |len: usize| (0..len).map(|i| i as u8).collect::<Vec<_>>();
        // Dopisek RTC i dopełnienie do 128 KiB (wypalarki) – dane z przodu zostają.
        for len in [0x8010, 0x1_0000, 0x2_0000] {
            let out = fit(&sram(len), SaveKind::Sram);
            assert_eq!(out.len(), 0x8000);
            assert_eq!(&out[..0x8000], &sram(0x8000)[..]);
        }
        // Za krótki plik: reszta jak w wyczyszczonej pamięci.
        let out = fit(&[1, 2, 3], SaveKind::Flash64);
        assert_eq!((out.len(), &out[..4]), (0x1_0000, &[1u8, 2, 3, 0xFF][..]));
    }

    #[test]
    fn eeprom_keeps_512_byte_size_and_trims_rtc() {
        assert_eq!(fit(&[7; 0x200], SaveKind::Eeprom).len(), 0x200);
        assert_eq!(fit(&[7; 0x210], SaveKind::Eeprom).len(), 0x200);
        assert_eq!(fit(&[7; 0x2000], SaveKind::Eeprom).len(), 0x2000);
        assert_eq!(
            fit(&[7; 0x2_0000], SaveKind::Eeprom).len(),
            0x2000,
            "dopełnienie wypalarki"
        );
    }

    #[test]
    fn libretro_vba_layout_picks_the_region_with_data() {
        let mut f = vec![0xFF; LIBRETRO_LEN];
        f[0x2_0000..0x2_0004].copy_from_slice(&[1, 2, 3, 4]); // dane EEPROM na końcu
        assert_eq!(&fit(&f, SaveKind::Eeprom)[..4], &[1, 2, 3, 4]);
        f[0..2].copy_from_slice(&[9, 9]);
        assert_eq!(
            &fit(&f, SaveKind::Flash128)[..2],
            &[9, 9],
            "Flash/SRAM biorą początek pliku"
        );
    }
}
