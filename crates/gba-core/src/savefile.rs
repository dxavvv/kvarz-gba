//! Loading save files from other GBA emulators.
//!
//! GBA cartridge saves are a raw memory dump (SRAM 32 KiB, Flash 64/128 KiB, EEPROM
//! 512 B / 8 KiB), but in practice the files differ in their "packaging":
//!
//! | Source                         | What is different                                            |
//! |--------------------------------|--------------------------------------------------------------|
//! | mGBA, VBA, Goomba, flashcarts  | raw dump (`.sav`); mGBA appends a 16-byte RTC marker after the data (size + 16) |
//! | No$GBA                         | header `NocashGbaBackupMediaSavDataFile`, data optionally RLE-packed |
//! | DeSmuME (`.dsv`)               | raw dump with a text footer appended                         |
//! | RetroArch (`.srm`)             | usually raw; VBA cores make a 136 KiB file (128 KiB + 8 KiB) |
//! | Flashers and tools             | save padded to 64/128 KiB or cut short                       |
//!
//! [`parse_container`] removes the packaging, [`fit`] adapts the size to the game's memory chip,
//! and [`guess_kind`] guesses the memory type from the file size when the ROM has no SDK marker.
//!
//! Format sources: layout of the No$GBA header: DeSmuME wiki, "No gba save format"; mGBA's RTC marker:
//! `GBASavedataRTCBuffer` in mGBA (`savedata.c`). The 136 KiB variant (libretro VBA) and the bytes of the
//! repeat counter in No$GBA's RLE are heuristic assumptions: without a reference file they could
//! not be verified.

use crate::cart::SaveKind;

/// The packaging in which the save file came.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveFormat {
    /// Plain memory dump (mGBA, VBA, flashcarts…), also with an RTC marker appended.
    Raw,
    /// No$GBA file (0x50-byte header, raw or packed data).
    NoCash,
    /// DeSmuME `.dsv` file (dump + footer).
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

/// Result of removing the packaging.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Parsed {
    pub payload: Vec<u8>,
    pub format: SaveFormat,
}

const NOCASH_ID: &[u8] = b"NocashGbaBackupMediaSavDataFile";
const NOCASH_HEADER: usize = 0x50;
const DSV_MARKER: &[u8] =
    b"|<--Snip above here to create a raw sav by excluding this DeSmuME savedata footer:";
/// 136 KiB file from the VBA cores in RetroArch: 128 KiB (SRAM/Flash) + 8 KiB (EEPROM).
const LIBRETRO_LEN: usize = 0x2_2000;
/// This many bytes after the data count as an appendix (mGBA's RTC marker has 16 B, tools add various metadata).
const TRAILER_MAX: usize = 0x100;

/// Size of the memory chip in bytes (EEPROM: the maximum, 8 KiB).
pub fn chip_size(kind: SaveKind) -> usize {
    match kind {
        SaveKind::None | SaveKind::Sram => 0x8000,
        SaveKind::Flash64 => 0x1_0000,
        SaveKind::Flash128 => 0x2_0000,
        SaveKind::Eeprom => 0x2000,
    }
}

/// Removes the No$GBA / DeSmuME packaging; other files are treated as raw.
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
        // 0x48 = size of the data, 0x4C = start of the data in the file (usually 0x50).
        let start = if (NOCASH_HEADER..=b.len()).contains(&size_b) {
            size_b
        } else {
            NOCASH_HEADER
        };
        let end = start.saturating_add(size_a).min(b.len());
        b[start..end].to_vec()
    } else {
        // 0x48 = packed size, 0x4C = unpacked size.
        let end = NOCASH_HEADER.saturating_add(size_a).min(b.len());
        unpack_rle(&b[NOCASH_HEADER..end], size_b)
    })
}

/// Unpacks No$GBA RLE: `xx>0x80 yy` = `yy` × (xx−0x80); `0x80 yy lo hi` = `yy` × (lo|hi<<8);
/// `xx<0x80 …` = copy of the next `xx` bytes; `0` ends the stream.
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

/// Guesses the memory type from the size of a raw save (allowing for an RTC appendix).
/// Returns `None` when the size does not match any known chip.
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

/// Fits save data to the chip `kind`: cuts off appendices (RTC) and flasher padding, and fills
/// files that are too short with 0xFF (the state of erased memory).
pub fn fit(payload: &[u8], kind: SaveKind) -> Vec<u8> {
    let n = chip_size(kind);
    let mut src = payload;
    if payload.len() == LIBRETRO_LEN {
        // VBA cores: main memory at the front, EEPROM (8 KiB) at the end; we take the part that has data.
        let (head, tail) = payload.split_at(0x2_0000);
        src = if kind == SaveKind::Eeprom && !is_blank(tail) {
            tail
        } else {
            head
        };
    }
    // EEPROM is sometimes saved as 512 B; we keep that length if the file is like that or has an appendix.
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
        let f = nocash(0, 4, 0x50, &[9, 8, 7, 6, 0xAA, 0xAA]); // size 4, the rest is garbage
        let p = parse_container(&f);
        assert_eq!(p.format, SaveFormat::NoCash);
        assert_eq!(p.payload, [9, 8, 7, 6]);
    }

    #[test]
    fn nocash_compressed_payload_is_unpacked() {
        // 0x83 0xFF → 3×0xFF; 0x02 'A' 'B' → copy; 0x80 0x00 lo hi → 5×0x00; end.
        let body = [0x83, 0xFF, 0x02, b'A', b'B', 0x80, 0x00, 0x05, 0x00, 0x00];
        let f = nocash(1, body.len() as u32, 10, &body);
        let p = parse_container(&f);
        assert_eq!(p.format, SaveFormat::NoCash);
        assert_eq!(p.payload, [0xFF, 0xFF, 0xFF, b'A', b'B', 0, 0, 0, 0, 0]);
    }

    #[test]
    fn nocash_truncated_or_hostile_files_do_not_panic() {
        // Declared size larger than the file, a truncated RLE stream and a huge "unpacked size".
        let f = nocash(0, 0xFFFF_FFF0, 0x50, &[1, 2, 3]);
        assert_eq!(parse_container(&f).payload, [1, 2, 3]);
        let f = nocash(1, 3, 0xFFFF_FFFF, &[0x80, 0xFF]);
        assert!(parse_container(&f).payload.is_empty());
        let f = nocash(1, 0x100, 0xFFFF_FFFF, &[0xFF, 0xAB]); // 127 bytes of 0xAB and the end of data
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
        // RTC appendix and padding to 128 KiB (flashers): the data at the front stays.
        for len in [0x8010, 0x1_0000, 0x2_0000] {
            let out = fit(&sram(len), SaveKind::Sram);
            assert_eq!(out.len(), 0x8000);
            assert_eq!(&out[..0x8000], &sram(0x8000)[..]);
        }
        // File too short: the rest as in erased memory.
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
            "flasher padding"
        );
    }

    #[test]
    fn libretro_vba_layout_picks_the_region_with_data() {
        let mut f = vec![0xFF; LIBRETRO_LEN];
        f[0x2_0000..0x2_0004].copy_from_slice(&[1, 2, 3, 4]); // EEPROM data at the end
        assert_eq!(&fit(&f, SaveKind::Eeprom)[..4], &[1, 2, 3, 4]);
        f[0..2].copy_from_slice(&[9, 9]);
        assert_eq!(
            &fit(&f, SaveKind::Flash128)[..2],
            &[9, 9],
            "Flash/SRAM take the beginning of the file"
        );
    }
}
