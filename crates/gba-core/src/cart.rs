//! Cartridge: ROM, save memory (SRAM, Flash 64/128 KiB, EEPROM 512 B/8 KiB) and an optional RTC.

use crate::gpio::{Hardware, Port, SensorInput, Tilt};
use crate::rtc::{Clock, Rtc};
use crate::savefile::{self, SaveFormat};
use crate::state::{Snapshot, StateReader, StateWriter};

/// Kind of save memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveKind {
    None,
    Sram,
    Flash64,
    Flash128,
    Eeprom,
}

impl SaveKind {
    /// Detects the type from the markers that Nintendo's SDK puts into the ROM
    /// (`SRAM_V113`, `FLASH1M_V103`, `EEPROM_V124`…).
    pub fn detect(rom: &[u8]) -> SaveKind {
        let has = |needle: &[u8]| rom.windows(needle.len()).any(|w| w == needle);
        if has(b"FLASH1M_V") {
            SaveKind::Flash128
        } else if has(b"FLASH512_V") || has(b"FLASH_V") {
            SaveKind::Flash64
        } else if has(b"EEPROM_V") {
            SaveKind::Eeprom
        } else if has(b"SRAM_V") || has(b"SRAM_F_V") {
            SaveKind::Sram
        } else {
            SaveKind::None
        }
    }
}

pub struct Cartridge {
    pub rom: Vec<u8>,
    backup: Backup,
    dirty: bool,
    /// Cartridge clock (GPIO): only games with the `SIIRTC_V` library (Pokémon R/S/E, Boktai…).
    rtc: Option<Rtc>,
    /// Rumble, gyroscope and solar sensor on the GPIO port.
    port: Option<Port>,
    tilt: Option<Tilt>,
    hardware: Hardware,
    /// What the player "does" with the cartridge (tilt, light).
    sensors: SensorInput,
    rom_crc: u32,
    /// The ROM had no SDK marker with the memory type, so the type may be guessed from the save file.
    kind_guessable: bool,
}

/// What was established while loading a save file (to show to the user).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SaveLoad {
    pub format: SaveFormat,
    /// Memory type in use after loading.
    pub kind: SaveKind,
    /// The type was guessed from the file size (the ROM had no marker).
    pub kind_guessed: bool,
}

/// Data from the ROM header (GBATEK: GBA Cartridge Header, 0xA0–0xBD).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RomInfo {
    pub title: String,
    pub game_code: String,
    pub maker_code: String,
    pub version: u8,
    pub size: usize,
    pub save: SaveKind,
    pub has_rtc: bool,
    pub hardware: Hardware,
    /// Whether the header checksum (0xBD) is correct.
    pub header_ok: bool,
}

enum Backup {
    Sram(Vec<u8>),
    Flash(Flash),
    Eeprom(Eeprom),
}

impl Cartridge {
    pub fn new(rom: Vec<u8>) -> Self {
        let kind = SaveKind::detect(&rom);
        let mut cart = Self::with_save_kind(rom, kind);
        cart.kind_guessable = kind == SaveKind::None;
        cart
    }

    pub fn with_save_kind(rom: Vec<u8>, kind: SaveKind) -> Self {
        let backup = Self::backup_for(kind);
        let has_rtc = rom.windows(8).any(|w| w == b"SIIRTC_V");
        let rom_crc = crate::state::crc32(&rom);
        let hardware = Hardware::detect(&rom);
        Self {
            rom,
            backup,
            dirty: false,
            rtc: has_rtc.then(Rtc::new),
            port: hardware.uses_gpio().then(|| Port::new(hardware)),
            tilt: hardware.tilt.then(Tilt::new),
            hardware,
            sensors: SensorInput::default(),
            rom_crc,
            kind_guessable: false,
        }
    }

    fn backup_for(kind: SaveKind) -> Backup {
        match kind {
            // No marker: we provide SRAM, which costs nothing and is used by some homebrew.
            SaveKind::None | SaveKind::Sram => Backup::Sram(vec![0xFF; 0x8000]),
            SaveKind::Flash64 => Backup::Flash(Flash::new(0x1_0000, 0x32, 0x1B)),
            SaveKind::Flash128 => Backup::Flash(Flash::new(0x2_0000, 0xC2, 0x09)),
            SaveKind::Eeprom => Backup::Eeprom(Eeprom::new()),
        }
    }

    // ---- RTC (GPIO) ---------------------------------------------------------------

    /// Checksum of the ROM; identifies the game in save state files.
    pub fn rom_crc(&self) -> u32 {
        self.rom_crc
    }

    /// Reads the ROM header; the fields are empty when the file is shorter than the header.
    pub fn info(&self) -> RomInfo {
        let text = |a: usize, b: usize| {
            let bytes = self.rom.get(a..b).unwrap_or(&[]);
            let end = bytes.iter().position(|&c| c == 0).unwrap_or(bytes.len());
            bytes[..end]
                .iter()
                .map(|&c| {
                    if (0x20..0x7F).contains(&c) {
                        c as char
                    } else {
                        '?'
                    }
                })
                .collect::<String>()
        };
        // GBATEK: complement check = -(sum of bytes 0xA0..0xBC) - 0x19.
        let header_ok = self.rom.len() > 0xBD
            && self.rom[0xA0..0xBD]
                .iter()
                .fold(0x19u8, |acc, &b| acc.wrapping_add(b))
                .wrapping_neg()
                == self.rom[0xBD];
        RomInfo {
            title: text(0xA0, 0xAC),
            game_code: text(0xAC, 0xB0),
            maker_code: text(0xB0, 0xB2),
            version: self.rom.get(0xBC).copied().unwrap_or(0),
            size: self.rom.len(),
            save: self.save_kind(),
            has_rtc: self.has_rtc(),
            hardware: self.hardware,
            header_ok,
        }
    }

    /// Replaces a halfword of the ROM (a patch from cheat codes) and returns the previous one; `None` when
    /// the address is outside the cartridge.
    pub(crate) fn patch_rom(&mut self, offset: usize, bytes: [u8; 2]) -> Option<[u8; 2]> {
        let slot = self.rom.get_mut(offset..offset.checked_add(2)?)?;
        let old = [slot[0], slot[1]];
        slot.copy_from_slice(&bytes);
        Some(old)
    }

    /// Whether the cartridge's rumble motor is on now (a rumble game is recognised by the code in the header).
    pub fn rumble_active(&self) -> bool {
        self.port.as_ref().is_some_and(Port::motor)
    }

    pub fn has_rumble(&self) -> bool {
        self.hardware.rumble
    }

    /// Tilt, rotation and light for the sensors in the cartridge.
    pub fn set_sensors(&mut self, sensors: SensorInput) {
        self.sensors = sensors;
    }

    pub fn has_rtc(&self) -> bool {
        self.rtc.is_some()
    }

    /// Connects the time source for the RTC (without it the clock stays at 2001-01-01 00:00:00).
    pub fn set_rtc_clock(&mut self, clock: Clock) {
        if let Some(r) = &mut self.rtc {
            r.set_clock(clock);
        }
    }

    /// Read of the GPIO port at `offset` (0xC4..=0xC9 in ROM); `None` = ordinary ROM read.
    pub fn gpio_read(&self, offset: u32) -> Option<u16> {
        let Some(rtc) = &self.rtc else {
            return self.port.as_ref()?.read(offset);
        };
        if !(0xC4..=0xC9).contains(&offset) || !rtc.readable() {
            return None;
        }
        let mut value = rtc.read(offset);
        // Boktai: a solar sensor sits next to the clock on the same port.
        if let Some(port) = &self.port
            && offset & !1 == 0xC4
        {
            value |= u16::from(port.inputs());
        }
        Some(value)
    }

    pub fn gpio_write(&mut self, offset: u32, value: u16) {
        if let Some(port) = &mut self.port {
            port.write(offset, value, &self.sensors);
        }
        if let Some(rtc) = &mut self.rtc
            && (0xC4..=0xC9).contains(&offset)
        {
            rtc.write(offset, value);
        }
    }

    pub fn save_kind(&self) -> SaveKind {
        match &self.backup {
            Backup::Sram(_) => SaveKind::Sram,
            Backup::Flash(f) if f.data.len() > 0x1_0000 => SaveKind::Flash128,
            Backup::Flash(_) => SaveKind::Flash64,
            Backup::Eeprom(_) => SaveKind::Eeprom,
        }
    }

    pub fn has_eeprom(&self) -> bool {
        matches!(self.backup, Backup::Eeprom(_))
    }

    /// Bytes to store on disk (`None` when the game has no save memory).
    pub fn save_data(&self) -> Option<&[u8]> {
        match &self.backup {
            Backup::Sram(d) => Some(d),
            Backup::Flash(f) => Some(&f.data),
            Backup::Eeprom(e) => Some(e.data()),
        }
    }

    /// Loads a save from a file in any of the popular formats (a raw `.sav`/`.srm` from mGBA, VBA or
    /// flashcarts, a No$GBA file, a DeSmuME `.dsv`; see [`crate::savefile`]). The size is
    /// adapted to the game's chip; when the ROM has no memory type marker, the type follows from the file size.
    pub fn load_save(&mut self, bytes: &[u8]) -> SaveLoad {
        let parsed = savefile::parse_container(bytes);
        let mut guessed = false;
        if self.kind_guessable
            && let Some(kind) = savefile::guess_kind(parsed.payload.len())
            && kind != self.save_kind()
        {
            self.backup = Self::backup_for(kind);
            guessed = true;
        }
        let data = savefile::fit(&parsed.payload, self.save_kind());
        match &mut self.backup {
            Backup::Sram(d) => d.copy_from_slice(&data),
            Backup::Flash(f) => f.data.copy_from_slice(&data),
            Backup::Eeprom(e) => e.load(&data),
        }
        self.dirty = false;
        SaveLoad {
            format: parsed.format,
            kind: self.save_kind(),
            kind_guessed: guessed,
        }
    }

    /// `true` if the save has changed since the last call (clears the flag).
    pub fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    // ---- ROM -----------------------------------------------------------------

    /// Reads a word from ROM (aligned address); outside the ROM the bus returns the address counter.
    #[inline]
    pub fn rom_read32(&self, offset: u32) -> u32 {
        let i = (offset & 0x01FF_FFFC) as usize;
        match self.rom.get(i..i + 4) {
            Some(b) => u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            None => self.rom_read16(offset) as u32 | (self.rom_read16(offset + 2) as u32) << 16,
        }
    }

    /// Reads 16 bits from ROM. Outside the image the bus "floats" and returns address/2.
    #[inline]
    pub fn rom_read16(&self, offset: u32) -> u16 {
        let i = (offset & 0x01FF_FFFE) as usize;
        match self.rom.get(i..i + 2) {
            Some(b) => u16::from_le_bytes([b[0], b[1]]),
            None => (offset >> 1) as u16,
        }
    }

    #[inline]
    pub fn rom_read8(&self, offset: u32) -> u8 {
        (self.rom_read16(offset & !1) >> ((offset & 1) * 8)) as u8
    }

    // ---- backup (SRAM/Flash, 8-bit bus 0x0E000000) --------------------------

    pub fn backup_read8(&mut self, addr: u32) -> u8 {
        if let Some(value) = self.tilt.as_ref().and_then(|t| t.read(addr & 0xFFFF)) {
            return value;
        }
        match &mut self.backup {
            Backup::Sram(d) => d[(addr & 0x7FFF) as usize],
            Backup::Flash(f) => f.read(addr & 0xFFFF),
            _ => 0xFF,
        }
    }

    pub fn backup_write8(&mut self, addr: u32, value: u8) {
        if let Some(tilt) = &mut self.tilt {
            tilt.write(addr & 0xFFFF, value, &self.sensors);
        }
        match &mut self.backup {
            Backup::Sram(d) => {
                let i = (addr & 0x7FFF) as usize;
                if d[i] != value {
                    d[i] = value;
                    self.dirty = true;
                }
            }
            Backup::Flash(f) => {
                if f.write(addr & 0xFFFF, value) {
                    self.dirty = true;
                }
            }
            _ => {}
        }
    }

    // ---- EEPROM (serial bus through DMA3) ------------------------------------

    /// Tells the EEPROM the length of the DMA transfer, which reveals
    /// the size of the chip (6- or 14-bit address) on the first access.
    pub fn eeprom_dma_hint(&mut self, count: u32) {
        if let Backup::Eeprom(e) = &mut self.backup {
            e.dma_hint(count);
        }
    }

    pub fn eeprom_read(&mut self) -> u16 {
        match &mut self.backup {
            Backup::Eeprom(e) => e.read_bit(),
            _ => 1,
        }
    }

    pub fn eeprom_write(&mut self, value: u16) {
        if let Backup::Eeprom(e) = &mut self.backup
            && e.write_bit(value & 1 != 0)
        {
            self.dirty = true;
        }
    }
}

// ---- Flash ---------------------------------------------------------------------

/// Flash chip with a command state machine (AA/55/command), emulated without delays
/// (erasing and writing finish immediately).
struct Flash {
    data: Vec<u8>,
    state: u8,
    id_mode: bool,
    erase_armed: bool,
    write_next: bool,
    bank_next: bool,
    bank: usize,
    manufacturer: u8,
    device: u8,
}

impl Flash {
    fn new(size: usize, manufacturer: u8, device: u8) -> Self {
        Self {
            data: vec![0xFF; size],
            state: 0,
            id_mode: false,
            erase_armed: false,
            write_next: false,
            bank_next: false,
            bank: 0,
            manufacturer,
            device,
        }
    }

    fn index(&self, addr: u32) -> usize {
        (self.bank * 0x1_0000 + addr as usize) % self.data.len()
    }

    fn read(&mut self, addr: u32) -> u8 {
        if self.id_mode && addr < 2 {
            return if addr == 0 {
                self.manufacturer
            } else {
                self.device
            };
        }
        self.data[self.index(addr)]
    }

    /// Returns `true` if the contents of the chip changed.
    fn write(&mut self, addr: u32, value: u8) -> bool {
        if self.write_next {
            self.write_next = false;
            let i = self.index(addr);
            let new = self.data[i] & value; // programming can only clear bits
            let changed = new != self.data[i];
            self.data[i] = new;
            return changed;
        }
        if self.bank_next && addr == 0 {
            self.bank_next = false;
            self.bank = (value & 1) as usize % (self.data.len() / 0x1_0000);
            return false;
        }

        match self.state {
            0 => {
                if addr == 0x5555 && value == 0xAA {
                    self.state = 1;
                } else if value == 0xF0 {
                    self.id_mode = false;
                }
            }
            1 => {
                self.state = if addr == 0x2AAA && value == 0x55 {
                    2
                } else {
                    0
                }
            }
            _ => {
                self.state = 0;
                if addr == 0x5555 {
                    match value {
                        0x90 => self.id_mode = true,
                        0xF0 => self.id_mode = false,
                        0x80 => self.erase_armed = true,
                        0xA0 => self.write_next = true,
                        0xB0 if self.data.len() > 0x1_0000 => self.bank_next = true,
                        0x10 if self.erase_armed => {
                            self.erase_armed = false;
                            self.data.fill(0xFF);
                            return true;
                        }
                        _ => {}
                    }
                } else if value == 0x30 && self.erase_armed {
                    self.erase_armed = false;
                    let start = self.index(addr & 0xF000);
                    self.data[start..start + 0x1000].fill(0xFF);
                    return true;
                }
            }
        }
        false
    }
}

// ---- EEPROM ----------------------------------------------------------------------

struct Eeprom {
    /// Memory in 8-byte "blocks"; the size is 512 B (64 blocks) or 8 KiB (1024 blocks).
    data: Vec<u8>,
    /// Number of address bits (6 or 14); 0 = not known yet.
    addr_bits: u32,
    /// Bits received from the CPU in the current command.
    input: Vec<bool>,
    /// Bits to hand out on reading.
    output: Vec<bool>,
    out_pos: usize,
}

impl Eeprom {
    fn new() -> Self {
        Self {
            data: vec![0xFF; 0x2000],
            addr_bits: 0,
            input: Vec::new(),
            output: Vec::new(),
            out_pos: 0,
        }
    }

    fn data(&self) -> &[u8] {
        let len = if self.addr_bits == 6 { 0x200 } else { 0x2000 };
        &self.data[..len]
    }

    fn load(&mut self, bytes: &[u8]) {
        if bytes.len() == 0x200 {
            self.addr_bits = 6;
        } else if bytes.len() >= 0x2000 {
            self.addr_bits = 14;
        }
        let n = bytes.len().min(self.data.len());
        self.data[..n].copy_from_slice(&bytes[..n]);
    }

    fn dma_hint(&mut self, count: u32) {
        // Read: 2+n+1 bits (n=6 → 9, n=14 → 17); write: 2+n+64+1 (73 / 81).
        match count {
            9 | 73 => self.addr_bits = 6,
            17 | 81 => self.addr_bits = 14,
            _ => {}
        }
    }

    fn read_bit(&mut self) -> u16 {
        if self.out_pos < self.output.len() {
            let b = self.output[self.out_pos];
            self.out_pos += 1;
            b as u16
        } else {
            1 // "ready"
        }
    }

    /// Accepts one command bit; returns `true` if data was written.
    fn write_bit(&mut self, bit: bool) -> bool {
        self.input.push(bit);
        let bits = (if self.addr_bits == 0 {
            6
        } else {
            self.addr_bits
        }) as usize;
        if self.input.len() < 2 {
            return false;
        }
        let read = self.input[0] && self.input[1];
        let write = self.input[0] && !self.input[1];
        let read_len = 2 + bits + 1;
        let write_len = 2 + bits + 64 + 1;

        if read && self.input.len() == read_len {
            let block = self.block_index(bits);
            self.output.clear();
            self.output.extend([false; 4]); // 4 dummy bits at the beginning of the response
            for byte in 0..8 {
                for bit in (0..8).rev() {
                    self.output
                        .push(self.data[block * 8 + byte] >> bit & 1 != 0);
                }
            }
            self.out_pos = 0;
            self.input.clear();
        } else if write && self.input.len() == write_len {
            let block = self.block_index(bits);
            for byte in 0..8 {
                let mut v = 0u8;
                for bit in 0..8 {
                    v = v << 1 | self.input[2 + bits + byte * 8 + bit] as u8;
                }
                self.data[block * 8 + byte] = v;
            }
            self.input.clear();
            self.output.clear();
            return true;
        } else if !read && !write {
            self.input.clear();
        }
        false
    }

    fn block_index(&self, bits: usize) -> usize {
        let mut a = 0usize;
        for i in 0..bits {
            a = a << 1 | self.input[2 + i] as usize;
        }
        a & (self.data.len() / 8 - 1)
    }
}

fn pack_bits(bits: &[bool]) -> Vec<u8> {
    let mut out = vec![0u8; bits.len().div_ceil(8)];
    for (i, &b) in bits.iter().enumerate() {
        out[i / 8] |= (b as u8) << (i % 8);
    }
    out
}

fn unpack_bits(bytes: &[u8], len: usize) -> Vec<bool> {
    (0..len)
        .map(|i| bytes.get(i / 8).is_some_and(|b| b >> (i % 8) & 1 != 0))
        .collect()
}

impl Snapshot for Cartridge {
    /// The ROM is not stored (it comes from the file); we store the save memory and the RTC.
    fn save(&self, w: &mut StateWriter) {
        match &self.backup {
            Backup::Sram(d) => {
                w.u8(0);
                w.bytes(d);
            }
            Backup::Flash(f) => {
                w.u8(1);
                w.bytes(&f.data);
                w.u8(f.state);
                w.bool(f.id_mode);
                w.bool(f.erase_armed);
                w.bool(f.write_next);
                w.bool(f.bank_next);
                w.u8(f.bank as u8);
            }
            Backup::Eeprom(e) => {
                w.u8(2);
                w.bytes(&e.data);
                w.u8(e.addr_bits as u8);
                w.u32(e.input.len() as u32);
                w.vec(&pack_bits(&e.input));
                w.u32(e.output.len() as u32);
                w.vec(&pack_bits(&e.output));
                w.u32(e.out_pos as u32);
            }
        }
        w.bool(self.rtc.is_some());
        if let Some(rtc) = &self.rtc {
            rtc.save(w);
        }
        // At the very end: states from versions without sensors simply end earlier.
        if let Some(port) = &self.port {
            port.save(w);
        }
        if let Some(tilt) = &self.tilt {
            tilt.save(w);
        }
    }

    fn load(&mut self, r: &mut StateReader) {
        let tag = r.u8();
        match (&mut self.backup, tag) {
            (Backup::Sram(d), 0) => r.bytes_into(d),
            (Backup::Flash(f), 1) => {
                r.bytes_into(&mut f.data);
                f.state = r.u8();
                f.id_mode = r.bool();
                f.erase_armed = r.bool();
                f.write_next = r.bool();
                f.bank_next = r.bool();
                f.bank = r.u8() as usize % (f.data.len() / 0x1_0000);
            }
            (Backup::Eeprom(e), 2) => {
                r.bytes_into(&mut e.data);
                e.addr_bits = r.u8() as u32;
                let n = r.u32() as usize;
                e.input = unpack_bits(&r.vec(), n.min(256));
                let n = r.u32() as usize;
                e.output = unpack_bits(&r.vec(), n.min(256));
                e.out_pos = r.u32() as usize;
            }
            _ => r.fail(), // a state with a different save memory type than this game has
        }
        let had_rtc = r.bool();
        match (&mut self.rtc, had_rtc) {
            (Some(rtc), true) => rtc.load(r),
            (None, false) => {}
            _ => r.fail(),
        }
        if r.has_more() {
            if let Some(port) = &mut self.port {
                port.load(r);
            }
            if let Some(tilt) = &mut self.tilt {
                tilt.load(r);
            }
        }
        self.dirty = true; // the save contents may have changed, so let the frontend store them
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rumble_games_are_recognised_by_game_code() {
        let mut rom = vec![0u8; 0x200];
        assert!(!Cartridge::new(rom.clone()).has_rumble());
        rom[0xAC..0xB0].copy_from_slice(b"V49E");
        assert!(Cartridge::new(rom.clone()).has_rumble());
        rom[0xAC..0xB0].copy_from_slice(b"RZWP");
        assert!(Cartridge::new(rom).has_rumble());
    }

    #[test]
    fn rumble_motor_needs_output_direction_and_bit_3() {
        let mut rom = vec![0u8; 0x200];
        rom[0xAC..0xB0].copy_from_slice(b"V49J");
        let mut cart = Cartridge::new(rom);
        cart.gpio_write(0xC4, 8);
        assert!(!cart.rumble_active(), "bit 3 is still an input");
        cart.gpio_write(0xC6, 8);
        assert!(cart.rumble_active());
        cart.gpio_write(0xC4, 0);
        assert!(!cart.rumble_active());
        // Reading the port works only once enabled (0xC8); before that it is ordinary ROM.
        assert_eq!(cart.gpio_read(0xC4), None);
        cart.gpio_write(0xC8, 1);
        cart.gpio_write(0xC4, 8);
        assert_eq!(cart.gpio_read(0xC4), Some(8));
    }

    fn rom_with(code: &[u8; 4], marker: &[u8]) -> Vec<u8> {
        let mut rom = vec![0; 0x400];
        rom[0xAC..0xB0].copy_from_slice(code);
        rom[0x200..0x200 + marker.len()].copy_from_slice(marker);
        rom
    }

    #[test]
    fn boktai_reads_the_solar_flag_next_to_the_clock() {
        let mut cart = Cartridge::new(rom_with(b"U3IE", b"SIIRTC_V001"));
        assert!(cart.has_rtc() && cart.info().hardware.solar);
        cart.set_sensors(SensorInput {
            light: crate::gpio::MAX_LIGHT,
            ..SensorInput::default()
        });
        cart.gpio_write(0xC8, 1);
        cart.gpio_write(0xC6, 7);
        cart.gpio_write(0xC4, 2);
        cart.gpio_write(0xC4, 0);
        let mut level = 0;
        while cart.gpio_read(0xC4).unwrap() & 8 == 0 && level < 0x100 {
            cart.gpio_write(0xC4, 1);
            cart.gpio_write(0xC4, 0);
            level += 1;
        }
        assert_eq!(level, 0x50);
    }

    #[test]
    fn tilt_sensor_sits_next_to_the_eeprom() {
        let mut cart = Cartridge::new(rom_with(b"KYGE", b"EEPROM_V122"));
        assert!(cart.has_eeprom());
        cart.set_sensors(SensorInput {
            tilt_x: -1000,
            ..SensorInput::default()
        });
        cart.backup_write8(0x0E00_8000, 0x55);
        cart.backup_write8(0x0E00_8100, 0xAA);
        assert_eq!(cart.backup_read8(0x0E00_8200), 0xC0);
        assert_eq!(cart.backup_read8(0x0E00_8300), 0x82);
        assert_eq!(
            cart.backup_read8(0x0E00_0000),
            0xFF,
            "the rest is unchanged"
        );
        assert!(
            !cart.take_dirty(),
            "the sensor does not mark the save as changed"
        );
    }

    #[test]
    fn save_state_keeps_the_sensor_port_and_still_loads_older_states() {
        let rom = rom_with(b"RZWE", b"SRAM_V113");
        let mut cart = Cartridge::new(rom.clone());
        cart.gpio_write(0xC8, 1);
        cart.gpio_write(0xC6, 0x0B);
        cart.gpio_write(0xC4, 8);
        let mut w = StateWriter::new();
        cart.save(&mut w);

        // Freshly started game: the port is not configured yet.
        let mut fresh = Cartridge::new(rom.clone());
        let mut r = StateReader::new(&w.buf);
        fresh.load(&mut r);
        assert!(r.ok() && fresh.rumble_active());
        assert_eq!(fresh.gpio_read(0xC6), Some(0x0B));

        // A state from version 0.2.1 has no port data (8 fields, 11 bytes).
        let mut fresh = Cartridge::new(rom);
        let mut r = StateReader::new(&w.buf[..w.buf.len() - 11]);
        fresh.load(&mut r);
        assert!(r.ok() && !fresh.rumble_active());
        assert_eq!(fresh.gpio_read(0xC6), None);
    }

    #[test]
    fn games_without_sensors_keep_plain_sram_at_those_addresses() {
        let mut cart = Cartridge::new(rom_with(b"AXXE", b"SRAM_V113"));
        cart.backup_write8(0x0E00_0200, 0x12);
        cart.backup_write8(0x0E00_8200, 0x34);
        assert_eq!(cart.backup_read8(0x0E00_0200), 0x34, "SRAM mirror");
        assert_eq!(cart.gpio_read(0xC4), None);
    }

    #[test]
    fn load_save_accepts_padded_and_rtc_suffixed_files() {
        // SRAM with an RTC suffix (mGBA: 32 KiB + 16 B) and padded to 128 KiB (flashers).
        for len in [0x8010usize, 0x2_0000] {
            let mut c = Cartridge::with_save_kind(vec![0; 4], SaveKind::Sram);
            let file: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
            let info = c.load_save(&file);
            assert_eq!(info.format, SaveFormat::Raw);
            assert!(!info.kind_guessed);
            assert_eq!(c.save_data().unwrap(), &file[..0x8000]);
        }
    }

    #[test]
    fn load_save_unwraps_nocash_and_dsv_containers() {
        let mut nocash = vec![0u8; 0x50];
        nocash[..31].copy_from_slice(b"NocashGbaBackupMediaSavDataFile");
        nocash[0x1F] = 0x1A;
        nocash[0x48..0x4C].copy_from_slice(&0x8000u32.to_le_bytes());
        nocash[0x4C..0x50].copy_from_slice(&0x50u32.to_le_bytes());
        nocash.extend((0..0x8000).map(|i| (i % 199) as u8));
        let mut c = Cartridge::with_save_kind(vec![0; 4], SaveKind::Sram);
        assert_eq!(c.load_save(&nocash).format, SaveFormat::NoCash);
        assert_eq!(c.save_data().unwrap()[..4], [0, 1, 2, 3]);

        let mut dsv = vec![0x11u8; 0x8000];
        dsv.extend_from_slice(b"|<--Snip above here to create a raw sav by excluding this DeSmuME savedata footer:\0\0|-DESMUME SAVE-|");
        let mut c = Cartridge::with_save_kind(vec![0; 4], SaveKind::Sram);
        assert_eq!(c.load_save(&dsv).format, SaveFormat::DeSmuMe);
        assert!(c.save_data().unwrap().iter().all(|&b| b == 0x11));
    }

    #[test]
    fn rom_without_marker_adopts_the_save_type_from_file_size() {
        // ROM without an SDK marker: a 128 KiB file means Flash 1M, 512 B means EEPROM 4 Kbit.
        let mut c = Cartridge::new(vec![0; 64]);
        let info = c.load_save(&vec![0x42; 0x2_0000]);
        assert!(info.kind_guessed);
        assert_eq!(c.save_kind(), SaveKind::Flash128);
        let mut c = Cartridge::new(vec![0; 64]);
        c.load_save(&[1; 0x200]);
        assert_eq!(c.save_kind(), SaveKind::Eeprom);
        assert_eq!(c.save_data().unwrap().len(), 0x200);
        // A ROM with a marker does not change its type because of the file size.
        let mut c = Cartridge::new(b"xxxxSRAM_V113xxxx".to_vec());
        let info = c.load_save(&vec![0; 0x2_0000]);
        assert!(!info.kind_guessed);
        assert_eq!(c.save_kind(), SaveKind::Sram);
    }

    #[test]
    fn detect_save_type_from_sdk_strings() {
        assert_eq!(SaveKind::detect(b"xxFLASH1M_V103yy"), SaveKind::Flash128);
        assert_eq!(SaveKind::detect(b"..FLASH512_V131.."), SaveKind::Flash64);
        assert_eq!(SaveKind::detect(b"EEPROM_V124"), SaveKind::Eeprom);
        assert_eq!(SaveKind::detect(b"SRAM_V113"), SaveKind::Sram);
        assert_eq!(SaveKind::detect(b"nothing here"), SaveKind::None);
    }

    #[test]
    fn rom_reads_past_end_are_open_bus() {
        let c = Cartridge::new(vec![0x34, 0x12]);
        assert_eq!(c.rom_read16(0), 0x1234);
        assert_eq!(c.rom_read16(0x100), 0x0080);
        assert_eq!(c.rom_read8(1), 0x12);
    }

    #[test]
    fn sram_roundtrip_and_dirty_flag() {
        let mut c = Cartridge::with_save_kind(vec![0; 4], SaveKind::Sram);
        c.backup_write8(0x0E00_0010, 0x42);
        assert_eq!(c.backup_read8(0x0E00_0010), 0x42);
        assert!(c.take_dirty());
        assert!(!c.take_dirty());
        assert_eq!(c.save_data().unwrap()[0x10], 0x42);
    }

    fn flash_cmd(c: &mut Cartridge, cmd: u8) {
        c.backup_write8(0x5555, 0xAA);
        c.backup_write8(0x2AAA, 0x55);
        c.backup_write8(0x5555, cmd);
    }

    #[test]
    fn flash_id_program_and_erase() {
        let mut c = Cartridge::with_save_kind(vec![0; 4], SaveKind::Flash128);
        flash_cmd(&mut c, 0x90);
        assert_eq!((c.backup_read8(0), c.backup_read8(1)), (0xC2, 0x09));
        flash_cmd(&mut c, 0xF0);
        assert_eq!(c.backup_read8(0), 0xFF);

        flash_cmd(&mut c, 0xA0);
        c.backup_write8(0x1234, 0x5A);
        assert_eq!(c.backup_read8(0x1234), 0x5A);

        flash_cmd(&mut c, 0x80);
        c.backup_write8(0x5555, 0xAA);
        c.backup_write8(0x2AAA, 0x55);
        c.backup_write8(0x1000, 0x30); // erase of sector 0x1000..0x1FFF
        assert_eq!(c.backup_read8(0x1234), 0xFF);
    }

    #[test]
    fn flash_bank_switching() {
        let mut c = Cartridge::with_save_kind(vec![0; 4], SaveKind::Flash128);
        flash_cmd(&mut c, 0xB0);
        c.backup_write8(0, 1);
        flash_cmd(&mut c, 0xA0);
        c.backup_write8(0x10, 0x11);
        flash_cmd(&mut c, 0xB0);
        c.backup_write8(0, 0);
        assert_eq!(c.backup_read8(0x10), 0xFF);
        assert_eq!(c.save_data().unwrap()[0x1_0010], 0x11);
    }

    fn eeprom_send(c: &mut Cartridge, bits: &[bool]) {
        for &b in bits {
            c.eeprom_write(b as u16);
        }
    }

    #[test]
    fn eeprom_write_then_read_block() {
        let mut c = Cartridge::with_save_kind(vec![0; 4], SaveKind::Eeprom);
        c.eeprom_dma_hint(73);
        // write of block 3: 1,0, address(6), 64 data bits, 0
        let mut cmd = vec![true, false];
        cmd.extend((0..6).rev().map(|i| (3 >> i) & 1 != 0));
        for byte in [1u8, 2, 3, 4, 5, 6, 7, 8] {
            cmd.extend((0..8).rev().map(|i| (byte >> i) & 1 != 0));
        }
        cmd.push(false);
        eeprom_send(&mut c, &cmd);
        assert!(c.take_dirty());

        // read: 1,1, address(6), 0 → response: 4 dummy bits + 64 data bits
        let mut req = vec![true, true];
        req.extend((0..6).rev().map(|i| (3 >> i) & 1 != 0));
        req.push(false);
        eeprom_send(&mut c, &req);
        for _ in 0..4 {
            assert_eq!(c.eeprom_read(), 0);
        }
        let mut got = [0u8; 8];
        for byte in got.iter_mut() {
            for _ in 0..8 {
                *byte = *byte << 1 | c.eeprom_read() as u8;
            }
        }
        assert_eq!(got, [1, 2, 3, 4, 5, 6, 7, 8]);
    }
}
