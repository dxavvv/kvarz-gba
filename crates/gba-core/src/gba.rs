//! Cały system: CPU + magistrala (pamięć, PPU, APU, timery, DMA).

use crate::bios;
use crate::bus::Bus;
use crate::cheats::Cheat;
use crate::cpu::Cpu;
use crate::ppu::{HEIGHT, WIDTH};
use crate::state::{self, Snapshot, StateReader, StateWriter};
use crate::sysbus::SysBus;

/// Maski przycisków zgodne z rejestrem KEYINPUT.
pub mod key {
    pub const A: u16 = 1 << 0;
    pub const B: u16 = 1 << 1;
    pub const SELECT: u16 = 1 << 2;
    pub const START: u16 = 1 << 3;
    pub const RIGHT: u16 = 1 << 4;
    pub const LEFT: u16 = 1 << 5;
    pub const UP: u16 = 1 << 6;
    pub const DOWN: u16 = 1 << 7;
    pub const R: u16 = 1 << 8;
    pub const L: u16 = 1 << 9;
}

/// Liczba cykli CPU na klatkę (228 linii × 1232 cykle).
pub const CYCLES_PER_FRAME: u32 = 228 * 1232;
/// Zegar CPU w Hz.
pub const CPU_HZ: u32 = 16_777_216;

/// Widok pamięci wideo i rejestrów I/O (bez możliwości zapisu).
pub struct VideoMemory<'a> {
    pub palette: &'a [u8],
    pub vram: &'a [u8],
    pub oam: &'a [u8],
    pub io: &'a [u8],
}

pub use crate::cart::RomInfo;

pub struct Gba {
    pub cpu: Cpu,
    pub bus: SysBus,
    /// Kody oszustw wykonywane na początku każdej klatki (nie są częścią save state'u).
    cheats: Vec<Cheat>,
    /// Co było w ROM-ie przed łatkami z kodów: (przesunięcie, bajty).
    patched: Vec<(usize, [u8; 2])>,
}

impl Gba {
    /// Tworzy konsolę z ROM-em. Bez pliku BIOS-u używany jest zastępczy
    /// (HLE) i start następuje od razu w grze. Z prawdziwym BIOS-em CPU
    /// startuje od adresu 0 (animacja logo), chyba że `skip_intro`.
    pub fn new(rom: Vec<u8>, bios_image: Option<Vec<u8>>, skip_intro: bool) -> Self {
        let hle = bios_image.is_none();
        let mut bus = SysBus::new(rom, bios_image.unwrap_or_else(bios::stub_bios));
        let mut cpu = Cpu::new();
        cpu.hle_bios = hle;
        if hle || skip_intro {
            cpu.skip_bios();
        }
        cpu.reset_pipeline(&mut bus);
        bus.cycles = 0;
        Self {
            cpu,
            bus,
            cheats: Vec::new(),
            patched: Vec::new(),
        }
    }

    /// Wykonuje jedną instrukcję CPU (lub krok uśpienia) i synchronizuje peryferia.
    pub fn step(&mut self) {
        if self.bus.halted {
            self.bus.flush_dma(); // śpiący CPU nie dotknie szyny, która by go uruchomiła
            self.bus.sync(); // uśpienie liczymy od aktualnego stanu peryferiów
            if self.bus.wake_pending() {
                self.bus.halted = false;
                self.bus.cycles += std::mem::take(&mut self.bus.wake_cost);
                // Przerwanie, które obudziło CPU, zostanie przyjęte po standardowym opóźnieniu –
                // CPU nie zdąży w tym czasie wykonać kolejnej instrukcji (np. ponownie SWI IntrWait).
                if !self.cpu.regs.cpsr().irq_disabled() {
                    self.bus.cycles += self.bus.cycles_until_irq_visible();
                }
                self.bus.sync();
            } else {
                self.bus.cycles += self.bus.cycles_until_event();
                self.bus.sync();
                self.bus.mark_idle_boundary();
                return;
            }
        }
        self.cpu.step(&mut self.bus);
        self.bus.sync_if_due();
        self.bus.mark_boundary();
    }

    /// Emuluje do końca bieżącej klatki (wejście w VBlank).
    pub fn run_frame(&mut self) {
        self.apply_cheats();
        self.bus.frame_ready = false;
        while !self.bus.frame_ready {
            self.step();
        }
        self.bus.flush_dma(); // między klatkami nic nie czeka (save state tego nie zapisuje)
    }

    /// Ustawia kody oszustw (pusta lista je wyłącza).
    pub fn set_cheats(&mut self, cheats: Vec<Cheat>) {
        // Łatki poprzednich kodów cofamy od ostatniej, bo mogły trafić w to samo miejsce.
        while let Some((offset, old)) = self.patched.pop() {
            self.bus.cart.patch_rom(offset, old);
        }
        for cheat in cheats.iter().filter(|c| c.is_rom_patch()) {
            let offset = (cheat.addr - 0x0800_0000) as usize;
            if let Some(old) = self
                .bus
                .cart
                .patch_rom(offset, (cheat.value as u16).to_le_bytes())
            {
                self.patched.push((offset, old));
            }
        }
        self.cheats = cheats;
    }

    pub fn cheat_count(&self) -> usize {
        self.cheats.len()
    }

    fn apply_cheats(&mut self) {
        // Zapisy kodów są „za darmo": nie przesuwają zegara emulacji.
        let cycles = self.bus.cycles;
        for cheat in &self.cheats {
            cheat.apply(&mut self.bus);
        }
        self.bus.cycles = cycles;
    }

    /// Przechył, obrót i światło dla czujników w kartridżu (żyroskop, Boktai…).
    pub fn set_sensors(&mut self, sensors: crate::gpio::SensorInput) {
        self.bus.cart.set_sensors(sensors);
    }

    pub fn set_keys(&mut self, pressed: u16) {
        self.bus.set_keys(pressed);
    }

    /// Ostatnio wyrenderowana klatka, 240×160 pikseli 0x00RRGGBB.
    pub fn framebuffer(&self) -> &[u32] {
        &self.bus.ppu.framebuffer
    }

    pub const fn screen_size() -> (usize, usize) {
        (WIDTH, HEIGHT)
    }

    /// Przenosi nagromadzone próbki audio (stereo, przeplot L/R, 65536 Hz) do `out`.
    pub fn drain_audio(&mut self, out: &mut Vec<f32>) {
        out.append(&mut self.bus.apu.out);
    }

    /// Surowy zrzut stanu (bez nagłówka) – szybki, do bufora przewijania wstecz.
    /// Wywołuj między klatkami (po `run_frame`).
    pub fn snapshot(&self) -> Vec<u8> {
        let mut w = StateWriter::new();
        self.cpu.save(&mut w);
        self.bus.save(&mut w);
        w.buf
    }

    /// Odtwarza surowy zrzut z [`Gba::snapshot`]. Zwraca `false` (i nie gwarantuje
    /// spójnego stanu), jeśli dane są ucięte lub nie pasują do tej gry.
    pub fn restore(&mut self, data: &[u8]) -> bool {
        let mut r = StateReader::new(data);
        self.cpu.load(&mut r);
        self.bus.load(&mut r);
        r.ok()
    }

    /// Stan gotowy do zapisu w pliku: nagłówek, suma kontrolna, identyfikacja ROM-u.
    pub fn save_state(&self) -> Vec<u8> {
        state::wrap(&self.snapshot(), self.bus.cart.rom_crc())
    }

    /// Wczytuje stan z pliku. Przy błędzie (inna gra, uszkodzony plik) nie zmienia emulatora.
    pub fn load_state(&mut self, file: &[u8]) -> Result<(), String> {
        let payload = state::unwrap(file, self.bus.cart.rom_crc())?;
        // Najpierw zapamiętujemy bieżący stan, by móc wrócić, gdy dane okażą się niespójne.
        let backup = self.snapshot();
        if self.restore(payload) {
            Ok(())
        } else {
            self.restore(&backup);
            Err("the state file doesn't match this emulator version".into())
        }
    }

    /// Podłącza zegar systemowy dla RTC kartridża (gry typu Pokémon Emerald).
    pub fn set_rtc_clock(&mut self, clock: crate::rtc::Clock) {
        self.bus.cart.set_rtc_clock(clock);
    }

    /// Zawartość pamięci zapisu, jeśli zmieniła się od ostatniego wywołania.
    pub fn take_save_if_dirty(&mut self) -> Option<Vec<u8>> {
        if self.bus.cart.take_dirty() {
            self.bus.cart.save_data().map(<[u8]>::to_vec)
        } else {
            None
        }
    }

    pub fn load_save(&mut self, bytes: &[u8]) -> crate::cart::SaveLoad {
        self.bus.cart.load_save(bytes)
    }

    /// Tylko do odczytu: pamięci wideo (dla narzędzi diagnostycznych frontendu).
    pub fn video_memory(&self) -> VideoMemory<'_> {
        VideoMemory {
            palette: &self.bus.palette,
            vram: &self.bus.vram,
            oam: &self.bus.oam,
            io: &self.bus.io,
        }
    }

    /// Ukrywa warstwy PPU do diagnostyki: bity 8–12 maski odpowiadają BG0–3 i OBJ jak w DISPCNT.
    pub fn set_layer_mask(&mut self, mask: u16) {
        self.bus.ppu.layer_mask = mask | 0xE0FF;
    }

    /// Włącza pomijanie rysowania pikseli (np. w klatkach turbo, których nikt nie zobaczy). Zegar PPU,
    /// przerwania i DMA działają jak zwykle – gra nie widzi różnicy, tylko obraz klatki jest nieaktualny.
    pub fn set_skip_render(&mut self, skip: bool) {
        self.bus.ppu.skip_render = skip;
    }

    /// Dane z nagłówka kartridża: tytuł, kod gry, wydawca (GBATEK: GBA Cartridge Header).
    /// Czy silnik wibracji w kartridżu jest teraz włączony (Drill Dozer, WarioWare: Twisted!).
    pub fn rumble_active(&self) -> bool {
        self.bus.cart.rumble_active()
    }

    pub fn rom_info(&self) -> RomInfo {
        self.bus.cart.info()
    }

    /// Odczyt bez efektów ubocznych dla narzędzi diagnostycznych.
    pub fn peek32(&mut self, addr: u32) -> u32 {
        let cycles = self.bus.cycles;
        let armed = std::mem::take(&mut self.bus.dma_armed); // podgląd nie może uruchomić DMA
        let v = self.bus.read32(addr);
        self.bus.dma_armed = armed;
        self.bus.cycles = cycles;
        v
    }
}
