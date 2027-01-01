//! Loading ROMs: plain `.gba` files and `.zip` archives (the first ROM inside).

use std::io::Read;
use std::path::Path;

use crate::i18n::{t, tf};

/// Extensions of Game Boy ROMs (a different console; the emulator does not run them).
const OTHER_CONSOLES: [&str; 5] = ["gb", "gbc", "nes", "sfc", "smc"];

/// Whether the bytes look like a GBA ROM: the header has the fixed byte 0x96 at 0xB2 (GBATEK).
pub fn looks_like_gba(rom: &[u8]) -> bool {
    rom.len() >= 0xC0 && rom[0xB2] == 0x96
}

/// Reads a ROM from disk. Returns the ROM bytes or a message for the user.
pub fn load(path: &Path) -> Result<Vec<u8>, String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let bytes = std::fs::read(path).map_err(|e| tf("Can't read the file: {0}", &[&e]))?;
    let rom = if ext == "zip" || bytes.starts_with(b"PK\x03\x04") {
        from_zip(&bytes)?
    } else {
        bytes
    };
    validate(&rom, &ext)?;
    Ok(rom)
}

fn from_zip(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes))
        .map_err(|e| tf("Corrupt ZIP archive: {0}", &[&e]))?;
    let mut other_console = None;
    for i in 0..zip.len() {
        let mut file = zip
            .by_index(i)
            .map_err(|e| tf("Archive error: {0}", &[&e]))?;
        let name = file
            .name()
            .map(|n| n.to_ascii_lowercase())
            .unwrap_or_default();
        let ext = name.rsplit('.').next().unwrap_or("").to_owned();
        if ["gba", "agb", "bin"].contains(&ext.as_str()) {
            let mut data = Vec::with_capacity(file.size() as usize);
            file.read_to_end(&mut data)
                .map_err(|e| tf("Extraction error: {0}", &[&e]))?;
            return Ok(data);
        }
        if OTHER_CONSOLES.contains(&ext.as_str()) {
            other_console = Some(ext);
        }
    }
    match other_console {
        Some(ext) => Err(other_console_message(&ext)),
        None => Err(t("The ZIP archive contains no .gba file").into()),
    }
}

/// Size of the real GBA BIOS.
pub const BIOS_SIZE: usize = 0x4000;

/// Reads a BIOS file and checks its size (a wrong file would hang the emulator, so we reject it with a message).
pub fn load_bios(path: &Path) -> Result<Vec<u8>, String> {
    let bytes = std::fs::read(path).map_err(|e| tf("Can't read the BIOS file: {0}", &[&e]))?;
    check_bios(&bytes)?;
    Ok(bytes)
}

fn check_bios(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() == BIOS_SIZE {
        Ok(())
    } else {
        Err(tf(
            "A GBA BIOS is exactly 16 KiB ({0} bytes), but this file is {1} bytes.",
            &[&BIOS_SIZE, &bytes.len()],
        ))
    }
}

fn other_console_message(ext: &str) -> String {
    let console = match ext {
        "gb" => "Game Boy",
        "gbc" => "Game Boy Color",
        "nes" => "NES",
        _ => "SNES",
    };
    tf(
        "This is a {0} ROM, and Kvarz only emulates the Game Boy Advance. A .gba file is needed.",
        &[&console],
    )
}

fn validate(rom: &[u8], ext: &str) -> Result<(), String> {
    if OTHER_CONSOLES.contains(&ext) {
        return Err(other_console_message(ext));
    }
    if rom.len() < 0xC0 {
        return Err(t("The file is too small to be a Game Boy Advance ROM.").into());
    }
    if rom.len() > 32 * 1024 * 1024 {
        return Err(t("The file is larger than 32 MiB – it isn't a GBA ROM.").into());
    }
    // A GB/GBC header has the Nintendo logo at 0x104, starting with CE ED 66 66.
    if rom.len() > 0x108 && rom[0x104..0x108] == [0xCE, 0xED, 0x66, 0x66] && !looks_like_gba(rom) {
        return Err(other_console_message("gb"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gba_header_is_recognised() {
        let mut rom = vec![0u8; 0x200];
        assert!(!looks_like_gba(&rom));
        rom[0xB2] = 0x96;
        assert!(looks_like_gba(&rom));
    }

    #[test]
    fn game_boy_rom_gets_a_clear_message() {
        let mut rom = vec![0u8; 0x200];
        rom[0x104..0x108].copy_from_slice(&[0xCE, 0xED, 0x66, 0x66]);
        assert!(validate(&rom, "gb").unwrap_err().contains("Game Boy ROM"));
        assert!(validate(&rom, "").unwrap_err().contains("Game Boy ROM"));
    }

    #[test]
    fn only_a_16_kib_file_is_accepted_as_bios() {
        assert!(check_bios(&vec![0; BIOS_SIZE]).is_ok());
        let err = check_bios(&[0; 100]).unwrap_err();
        assert!(err.contains("16 KiB") && err.contains("100 bytes"));
        assert!(check_bios(&vec![0; BIOS_SIZE + 1]).is_err());
    }

    #[test]
    fn tiny_and_oversized_files_are_rejected() {
        assert!(validate(&[0; 10], "gba").is_err());
        assert!(validate(&vec![0; 33 * 1024 * 1024], "gba").is_err());
        assert!(validate(&vec![0; 0x1000], "gba").is_ok());
    }
}
