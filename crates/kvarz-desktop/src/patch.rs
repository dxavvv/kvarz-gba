//! ROM patches in the IPS, UPS and BPS formats, in which game hacks and translations are distributed.
//!
//! A patch does not change the file on disk: we apply it to a copy of the ROM in memory. Patch files come
//! from the internet, so every read and write is checked: a damaged file ends with an error,
//! never with a panic or a gigantic allocation.

use std::fmt;
use std::path::{Path, PathBuf};

use crc32fast::hash as crc32;

use crate::i18n::{t, tf};
use crate::rom;

/// The largest ROM that fits in the address space of a GBA cartridge.
const MAX_ROM: usize = 32 * 1024 * 1024;

/// Patch extensions in search order: first the formats with checksums.
pub const EXTENSIONS: [&str; 3] = ["bps", "ups", "ips"];

#[derive(Debug, PartialEq, Eq)]
pub enum PatchError {
    /// Does not begin with `PATCH`, `UPS1` or `BPS1`.
    UnknownFormat,
    /// A file that is truncated, has a wrong checksum or refers outside the range.
    Damaged,
    /// A patch for another game or another version (the ROM checksum does not match).
    WrongRom,
    /// The result would be larger than 32 MiB.
    TooLarge,
}

impl fmt::Display for PatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::UnknownFormat => t("Unknown patch format (IPS, UPS and BPS are supported)."),
            Self::Damaged => t("The patch file is damaged."),
            Self::WrongRom => {
                t("This patch was made for a different ROM (another game, region or version).")
            }
            Self::TooLarge => t("The patched ROM would be larger than 32 MiB."),
        })
    }
}

/// Result of a successfully applied patch.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Patched(Vec<u8>),
    /// The ROM on disk is already patched with this patch (recognisable only in UPS and BPS).
    AlreadyApplied,
}

/// A ROM ready to run.
#[derive(Debug)]
pub struct Game {
    pub rom: Vec<u8>,
    /// The path from which the names of the save and the states are derived.
    pub save_base: PathBuf,
    /// The applied patch, if any.
    pub patch: Option<PathBuf>,
}

/// Reads a ROM and applies a patch: the one given in `explicit` or one lying next to it, named like the ROM.
/// A patch that does not fit is an error: silently running the original would mislead the player.
pub fn load_game(path: &Path, explicit: Option<&Path>) -> Result<Game, String> {
    let rom = rom::load(path)?;
    let Some(patch_path) = explicit
        .map(Path::to_path_buf)
        .or_else(|| find_beside(path))
    else {
        return Ok(Game {
            rom,
            save_base: path.to_path_buf(),
            patch: None,
        });
    };
    let name = patch_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("patch")
        .to_owned();
    let failed = |e: &dyn fmt::Display| tf("Couldn't apply the patch {0}: {1}", &[&name, &e]);
    let size = std::fs::metadata(&patch_path)
        .map_err(|e| failed(&e))?
        .len();
    if size > 2 * MAX_ROM as u64 {
        return Err(failed(&PatchError::TooLarge));
    }
    let bytes = std::fs::read(&patch_path).map_err(|e| failed(&e))?;
    match apply(&rom, &bytes).map_err(|e| failed(&e))? {
        // A shorter result does not even have a cartridge header.
        Outcome::Patched(out) if out.len() < 0xC0 => Err(failed(&PatchError::Damaged)),
        Outcome::Patched(out) => Ok(Game {
            rom: out,
            save_base: patched_name(path),
            patch: Some(patch_path),
        }),
        Outcome::AlreadyApplied => Ok(Game {
            rom,
            save_base: path.to_path_buf(),
            patch: None,
        }),
    }
}

/// The ROM with the same name as the patch (`game.ups` → `game.gba`), when someone opens only the patch.
pub fn rom_beside(patch_path: &Path) -> Option<PathBuf> {
    ["gba", "agb", "zip", "bin", "GBA"]
        .iter()
        .map(|ext| patch_path.with_extension(ext))
        .find(|p| p.is_file())
}

/// A patch lying next to the ROM and named like it (`game.gba` + `game.ups`).
pub fn find_beside(rom_path: &Path) -> Option<PathBuf> {
    EXTENSIONS
        .iter()
        .flat_map(|ext| [(*ext).to_owned(), ext.to_ascii_uppercase()])
        .map(|ext| rom_path.with_extension(ext))
        .find(|p| p.is_file())
}

/// Whether the path points to a patch file (by extension).
pub fn is_patch_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| EXTENSIONS.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// The path from which the save and state names of a patched game are derived: `game.gba` → `game.patched.gba`.
/// A hack must not overwrite the save of the original.
pub fn patched_name(rom_path: &Path) -> PathBuf {
    let stem = rom_path.file_stem().unwrap_or_default();
    let mut name = stem.to_os_string();
    name.push(".patched.gba");
    rom_path.with_file_name(name)
}

/// Applies a patch to a ROM. The format is recognised by the header, not the extension.
pub fn apply(rom: &[u8], patch: &[u8]) -> Result<Outcome, PatchError> {
    if patch.starts_with(b"PATCH") {
        ips(rom, patch).map(Outcome::Patched)
    } else if patch.starts_with(b"UPS1") {
        ups(rom, patch)
    } else if patch.starts_with(b"BPS1") {
        bps(rom, patch)
    } else {
        Err(PatchError::UnknownFormat)
    }
}

/// Patch reader: any read past the end means a damaged file.
struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn bytes(&mut self, n: usize) -> Result<&'a [u8], PatchError> {
        let end = self.pos.checked_add(n).ok_or(PatchError::Damaged)?;
        let out = self.data.get(self.pos..end).ok_or(PatchError::Damaged)?;
        self.pos = end;
        Ok(out)
    }

    fn byte(&mut self) -> Result<u8, PatchError> {
        Ok(self.bytes(1)?[0])
    }

    /// Big-endian number of `n` bytes (IPS).
    fn big_endian(&mut self, n: usize) -> Result<usize, PatchError> {
        Ok(self
            .bytes(n)?
            .iter()
            .fold(0, |acc, &b| acc << 8 | usize::from(b)))
    }

    /// Variable-length number (UPS and BPS): 7 bits per byte, the top bit ends the number.
    fn number(&mut self) -> Result<u64, PatchError> {
        let mut value = 0u64;
        let mut shift = 1u64;
        loop {
            let byte = self.byte()?;
            let part = u64::from(byte & 0x7F)
                .checked_mul(shift)
                .ok_or(PatchError::Damaged)?;
            value = value.checked_add(part).ok_or(PatchError::Damaged)?;
            if byte & 0x80 != 0 {
                return Ok(value);
            }
            shift = shift.checked_mul(128).ok_or(PatchError::Damaged)?;
            value = value.checked_add(shift).ok_or(PatchError::Damaged)?;
        }
    }

    /// Size or length: must not exceed the largest ROM.
    fn size(&mut self) -> Result<usize, PatchError> {
        let n = self.number()?;
        usize::try_from(n)
            .ok()
            .filter(|&n| n <= MAX_ROM)
            .ok_or(PatchError::TooLarge)
    }
}

fn ips(rom: &[u8], patch: &[u8]) -> Result<Vec<u8>, PatchError> {
    let mut r = Reader {
        data: patch,
        pos: 5,
    };
    let mut out = rom.to_vec();
    loop {
        let head = r.bytes(3)?;
        if head == b"EOF" {
            break;
        }
        let offset = head.iter().fold(0, |acc, &b| acc << 8 | usize::from(b));
        let len = r.big_endian(2)?;
        // Length 0 is a repetition of one byte (RLE).
        let (len, run) = if len == 0 {
            (r.big_endian(2)?, Some(r.byte()?))
        } else {
            (len, None)
        };
        // The offset has 24 bits and the length 16, so the end never exceeds 32 MiB.
        let end = offset + len;
        if end > out.len() {
            out.resize(end, 0);
        }
        match run {
            Some(byte) => out[offset..end].fill(byte),
            None => out[offset..end].copy_from_slice(r.bytes(len)?),
        }
    }
    // Extension of the format: three bytes after `EOF` shorten the file.
    if patch.len() - r.pos == 3 {
        out.truncate(r.big_endian(3)?);
    }
    Ok(out)
}

/// UPS and BPS footer: CRC32 of the source, the result and the patch itself (little-endian).
struct Footer {
    source: u32,
    target: u32,
}

fn footer(patch: &[u8]) -> Result<Footer, PatchError> {
    let start = patch.len().checked_sub(12).ok_or(PatchError::Damaged)?;
    let word =
        |at: usize| u32::from_le_bytes([patch[at], patch[at + 1], patch[at + 2], patch[at + 3]]);
    if crc32(&patch[..start + 8]) != word(start + 8) {
        return Err(PatchError::Damaged);
    }
    Ok(Footer {
        source: word(start),
        target: word(start + 4),
    })
}

/// Checks a ROM against the sums in the patch: `Ok(true)` = can be patched, `Ok(false)` = already patched.
fn check_source(rom: &[u8], sums: &Footer) -> Result<bool, PatchError> {
    let crc = crc32(rom);
    if crc == sums.source {
        Ok(true)
    } else if crc == sums.target {
        Ok(false)
    } else {
        Err(PatchError::WrongRom)
    }
}

fn ups(rom: &[u8], patch: &[u8]) -> Result<Outcome, PatchError> {
    let sums = footer(patch)?;
    let mut r = Reader {
        data: &patch[..patch.len() - 12],
        pos: 4,
    };
    let source_size = r.size()?;
    let target_size = r.size()?;
    if !check_source(rom, &sums)? {
        return Ok(Outcome::AlreadyApplied);
    }
    if rom.len() != source_size {
        return Err(PatchError::WrongRom);
    }
    let mut out = rom.to_vec();
    out.resize(target_size, 0);
    let mut at = 0usize;
    while r.pos < r.data.len() {
        at = at.checked_add(r.size()?).ok_or(PatchError::Damaged)?;
        // XOR bytes up to and including a zero; the zero also advances the position.
        loop {
            let x = r.byte()?;
            if let Some(b) = out.get_mut(at) {
                *b ^= x;
            }
            at = at.saturating_add(1);
            if x == 0 {
                break;
            }
        }
    }
    if crc32(&out) != sums.target {
        return Err(PatchError::Damaged);
    }
    Ok(Outcome::Patched(out))
}

fn bps(rom: &[u8], patch: &[u8]) -> Result<Outcome, PatchError> {
    let sums = footer(patch)?;
    let mut r = Reader {
        data: &patch[..patch.len() - 12],
        pos: 4,
    };
    let source_size = r.size()?;
    let target_size = r.size()?;
    let metadata = r.size()?;
    r.bytes(metadata)?;
    if !check_source(rom, &sums)? {
        return Ok(Outcome::AlreadyApplied);
    }
    if rom.len() != source_size {
        return Err(PatchError::WrongRom);
    }

    let mut out: Vec<u8> = Vec::with_capacity(target_size);
    let (mut source_at, mut target_at) = (0i64, 0i64);
    while r.pos < r.data.len() {
        let action = r.number()?;
        let len = usize::try_from(action >> 2)
            .ok()
            .and_then(|n| n.checked_add(1))
            .filter(|&n| n <= target_size - out.len())
            .ok_or(PatchError::Damaged)?;
        match action & 3 {
            // SourceRead: the same bytes from the same position.
            0 => {
                let part = rom.get(out.len()..out.len() + len);
                out.extend_from_slice(part.ok_or(PatchError::Damaged)?);
            }
            // TargetRead: new bytes stored in the patch.
            1 => out.extend_from_slice(r.bytes(len)?),
            // SourceCopy: a copy from anywhere in the original.
            2 => {
                let from = relative(&mut r, &mut source_at, len)?;
                let part = rom.get(from..from + len);
                out.extend_from_slice(part.ok_or(PatchError::Damaged)?);
            }
            // TargetCopy: a copy from the result built so far; it may overlap itself (RLE).
            _ => {
                let from = relative(&mut r, &mut target_at, len)?;
                if from >= out.len() {
                    return Err(PatchError::Damaged);
                }
                for i in from..from + len {
                    let byte = out[i];
                    out.push(byte);
                }
            }
        }
    }
    if out.len() != target_size || crc32(&out) != sums.target {
        return Err(PatchError::Damaged);
    }
    Ok(Outcome::Patched(out))
}

/// Moves the BPS copy pointer by a signed number and returns the beginning of the fragment.
fn relative(r: &mut Reader, at: &mut i64, len: usize) -> Result<usize, PatchError> {
    let data = r.number()?;
    let magnitude = i64::try_from(data >> 1).map_err(|_| PatchError::Damaged)?;
    let delta = if data & 1 != 0 { -magnitude } else { magnitude };
    let from = at.checked_add(delta).ok_or(PatchError::Damaged)?;
    let start = usize::try_from(from)
        .ok()
        .filter(|&n| n <= MAX_ROM)
        .ok_or(PatchError::Damaged)?;
    *at = from + len as i64;
    Ok(start)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode(mut n: u64, out: &mut Vec<u8>) {
        loop {
            let x = (n & 0x7F) as u8;
            n >>= 7;
            if n == 0 {
                out.push(x | 0x80);
                return;
            }
            out.push(x);
            n -= 1;
        }
    }

    /// Adds a footer with checksums.
    fn seal(mut patch: Vec<u8>, source: &[u8], target: &[u8]) -> Vec<u8> {
        patch.extend_from_slice(&crc32(source).to_le_bytes());
        patch.extend_from_slice(&crc32(target).to_le_bytes());
        let own = crc32(&patch);
        patch.extend_from_slice(&own.to_le_bytes());
        patch
    }

    fn patched(rom: &[u8], patch: &[u8]) -> Vec<u8> {
        match apply(rom, patch) {
            Ok(Outcome::Patched(v)) => v,
            other => panic!("expected a patched ROM, got {other:?}"),
        }
    }

    #[test]
    fn numbers_survive_a_round_trip() {
        for n in [
            0,
            1,
            127,
            128,
            129,
            16_511,
            16_512,
            0x00FF_FFFF,
            u64::from(u32::MAX),
        ] {
            let mut bytes = Vec::new();
            encode(n, &mut bytes);
            let mut r = Reader {
                data: &bytes,
                pos: 0,
            };
            assert_eq!(r.number(), Ok(n));
            assert_eq!(r.pos, bytes.len());
        }
    }

    #[test]
    fn ips_writes_records_runs_and_truncates() {
        let rom = [0u8; 8];
        let mut patch = b"PATCH".to_vec();
        patch.extend_from_slice(&[0, 0, 1, 0, 2, 0xAA, 0xBB]); // two bytes at 1
        patch.extend_from_slice(&[0, 0, 6, 0, 0, 0, 4, 0xCC]); // 4× 0xCC at 6 (makes the file longer)
        patch.extend_from_slice(b"EOF");
        assert_eq!(
            patched(&rom, &patch),
            [0, 0xAA, 0xBB, 0, 0, 0, 0xCC, 0xCC, 0xCC, 0xCC]
        );
        patch.extend_from_slice(&[0, 0, 3]);
        assert_eq!(patched(&rom, &patch), [0, 0xAA, 0xBB]);
    }

    #[test]
    fn ups_xors_blocks_and_checks_the_rom() {
        let source = *b"Hello, world";
        let target = *b"Jello, World!!";
        let mut patch = b"UPS1".to_vec();
        encode(source.len() as u64, &mut patch);
        encode(target.len() as u64, &mut patch);
        // Block at 0: 'H'^'J', then a zero.
        encode(0, &mut patch);
        patch.extend_from_slice(&[b'H' ^ b'J', 0]);
        // From position 2 to 'w' (7) there are five bytes of gap.
        encode(5, &mut patch);
        patch.extend_from_slice(&[b'w' ^ b'W', 0]);
        // From position 9 to 12 (outside the source) three bytes of gap.
        encode(3, &mut patch);
        patch.extend_from_slice(b"!!\0");
        let patch = seal(patch, &source, &target);

        assert_eq!(patched(&source, &patch), target);
        assert_eq!(apply(&target, &patch), Ok(Outcome::AlreadyApplied));
        assert_eq!(apply(b"Howdy, world", &patch), Err(PatchError::WrongRom));
    }

    #[test]
    fn bps_runs_all_four_actions() {
        let source = *b"0123456789";
        let target = *b"016789ABABAB67";
        let mut patch = b"BPS1".to_vec();
        encode(source.len() as u64, &mut patch);
        encode(target.len() as u64, &mut patch);
        encode(3, &mut patch);
        patch.extend_from_slice(b"xml");
        let action = |mode: u64, len: u64| (len - 1) << 2 | mode;
        encode(action(0, 2), &mut patch); // "01" from the same position
        encode(action(2, 4), &mut patch); // "6789" from 6
        encode(6 << 1, &mut patch);
        encode(action(1, 2), &mut patch);
        patch.extend_from_slice(b"AB");
        encode(action(3, 4), &mut patch); // "ABAB" from 6 of the result, overlapping
        encode(6 << 1, &mut patch);
        encode(action(2, 2), &mut patch); // "67": back from 10 to 6
        encode(4 << 1 | 1, &mut patch);
        let patch = seal(patch, &source, &target);

        assert_eq!(patched(&source, &patch), target);
        assert_eq!(apply(&target, &patch), Ok(Outcome::AlreadyApplied));
        assert_eq!(apply(b"9876543210", &patch), Err(PatchError::WrongRom));
    }

    #[test]
    fn damaged_patches_are_errors_and_never_panic() {
        assert_eq!(apply(b"rom", b"zip"), Err(PatchError::UnknownFormat));
        assert_eq!(apply(b"rom", b"PATCH\0\0"), Err(PatchError::Damaged));
        assert_eq!(apply(b"rom", b"UPS1"), Err(PatchError::Damaged));

        let source = *b"abc";
        let mut huge = b"BPS1".to_vec();
        encode(3, &mut huge);
        encode(u64::from(u32::MAX), &mut huge);
        assert_eq!(
            apply(&source, &seal(huge, &source, &source)),
            Err(PatchError::TooLarge)
        );

        // A copy from outside the source, from outside the result and from before the beginning.
        for (mode, delta) in [(2u64, 100u64), (3, 0), (2, 3)] {
            let mut bad = b"BPS1".to_vec();
            encode(3, &mut bad);
            encode(3, &mut bad);
            encode(0, &mut bad);
            encode(2 << 2 | mode, &mut bad);
            encode(if delta == 3 { 1 << 1 | 1 } else { delta << 1 }, &mut bad);
            assert_eq!(
                apply(&source, &seal(bad, &source, b"xyz")),
                Err(PatchError::Damaged),
                "mode {mode}"
            );
        }

        // A changed byte in the patch breaks its own checksum.
        let mut good = b"UPS1".to_vec();
        encode(3, &mut good);
        encode(3, &mut good);
        let mut good = seal(good, &source, &source);
        good[4] ^= 1;
        assert_eq!(apply(&source, &good), Err(PatchError::Damaged));

        // No truncated beginning of a valid IPS patch may cause a panic.
        let ips = b"PATCH\0\0\x01\0\x02\xAA\xBB\0\0\x06\0\0\0\x04\xCCEOF";
        for len in 0..ips.len() {
            assert!(apply(&source, &ips[..len]).is_err(), "length {len}");
        }
    }

    #[test]
    fn a_patch_beside_the_rom_is_applied_and_saved_separately() {
        let dir = std::env::temp_dir().join(format!("kvarz-patch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let rom_path = dir.join("hack.gba");
        std::fs::write(&rom_path, [0u8; 0x200]).unwrap();

        let plain = load_game(&rom_path, None).unwrap();
        assert_eq!((plain.patch, plain.save_base), (None, rom_path.clone()));

        let patch_path = dir.join("hack.ips");
        std::fs::write(&patch_path, b"PATCH\0\x01\0\0\x01\x7FEOF").unwrap();
        let game = load_game(&rom_path, None).unwrap();
        assert_eq!(game.rom[0x100], 0x7F);
        assert_eq!(game.patch, Some(patch_path.clone()));
        assert_eq!(game.save_base, dir.join("hack.patched.gba"));
        assert_eq!(rom_beside(&patch_path), Some(rom_path.clone()));

        std::fs::write(&patch_path, b"not a patch").unwrap();
        let error = load_game(&rom_path, None).unwrap_err();
        assert!(error.contains("hack.ips"), "{error}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn patched_games_get_their_own_save_names() {
        let rom = Path::new("games/Pokemon v1.1.gba");
        assert_eq!(
            patched_name(rom).with_extension("sav"),
            Path::new("games/Pokemon v1.1.patched.sav")
        );
        assert!(is_patch_file(Path::new("a/b.UPS")));
        assert!(!is_patch_file(rom));
    }
}
