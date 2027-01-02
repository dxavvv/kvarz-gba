//! The whole system: CPU + bus (memory, PPU, APU, timers, DMA).

use crate::bios;
use crate::bus::Bus;
use crate::cheats::Cheat;
use crate::cpu::Cpu;
use crate::ppu::{HEIGHT, WIDTH};
use crate::state::{self, Snapshot, StateReader, StateWriter};
use crate::sysbus::SysBus;

/// Button masks that match the KEYINPUT register.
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

/// Number of CPU cycles per frame (228 lines × 1232 cycles).
pub const CYCLES_PER_FRAME: u32 = 228 * 1232;
/// CPU clock in Hz.
pub const CPU_HZ: u32 = 16_777_216;

/// View of video memory and I/O registers (read-only).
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
    /// Cheat codes run at the beginning of every frame (not part of the save state).
    cheats: Vec<Cheat>,
    /// What was in the ROM before patches from codes: (offset, bytes).
    patched: Vec<(usize, [u8; 2])>,
}

impl Gba {
    /// Creates a console with a ROM. Without a BIOS file the replacement
    /// (HLE) is used and the game starts at once. With a real BIOS the CPU
    /// starts at address 0 (logo animation) unless `skip_intro`.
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

    /// Executes one CPU instruction (or a sleep step) and synchronises the peripherals.
    pub fn step(&mut self) {
        if self.bus.halted {
            self.bus.sleep_until_dma(); // a sleeping CPU will not touch the bus, which would start it
            self.bus.sync(); // sleep is counted from the current state of the peripherals
            if self.bus.wake_pending() {
                self.bus.halted = false;
                // The interrupt that woke the CPU is taken after the standard delay; in that time
                // the CPU cannot execute another instruction (e.g. SWI IntrWait again).
                if !self.cpu.regs.cpsr().irq_disabled() {
                    self.bus.sleep(self.bus.cycles_until_irq_visible());
                }
                let cost = std::mem::take(&mut self.bus.wake_cost);
                self.bus.sleep(cost);
                self.bus.sync();
            } else {
                self.bus.sleep(self.bus.cycles_until_event());
                self.bus.sync();
                return;
            }
        }
        self.cpu.step(&mut self.bus);
        self.bus.sync_if_due();
    }

    /// Emulates until the end of the current frame (entry into VBlank).
    pub fn run_frame(&mut self) {
        self.apply_cheats();
        self.bus.frame_ready = false;
        while !self.bus.frame_ready {
            self.step();
        }
        // Nothing may be pending between frames (save states do not store it).
        for _ in 0..8 {
            if self.bus.dma_armed == 0 {
                break;
            }
            self.step();
        }
        self.bus.sleep_until_dma();
    }

    /// Sets the cheat codes (an empty list turns them off).
    pub fn set_cheats(&mut self, cheats: Vec<Cheat>) {
        // Patches of the previous codes are undone starting from the last, as they may have hit the same place.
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
        // Writes by codes are "free": they do not advance the emulation clock.
        let cycles = self.bus.cycles;
        for cheat in &self.cheats {
            cheat.apply(&mut self.bus);
        }
        self.bus.cycles = cycles;
    }

    /// Tilt, rotation and light for the sensors in the cartridge (gyroscope, Boktai…).
    pub fn set_sensors(&mut self, sensors: crate::gpio::SensorInput) {
        self.bus.cart.set_sensors(sensors);
    }

    pub fn set_keys(&mut self, pressed: u16) {
        self.bus.set_keys(pressed);
    }

    /// The last rendered frame, 240×160 pixels 0x00RRGGBB.
    pub fn framebuffer(&self) -> &[u32] {
        &self.bus.ppu.framebuffer
    }

    pub const fn screen_size() -> (usize, usize) {
        (WIDTH, HEIGHT)
    }

    /// Moves the accumulated audio samples (stereo, interleaved L/R, 65536 Hz) to `out`.
    pub fn drain_audio(&mut self, out: &mut Vec<f32>) {
        out.append(&mut self.bus.apu.out);
    }

    /// Raw state dump (without a header): fast, for the rewind buffer.
    /// Call it between frames (after `run_frame`).
    pub fn snapshot(&self) -> Vec<u8> {
        let mut w = StateWriter::new();
        self.cpu.save(&mut w);
        self.bus.save(&mut w);
        w.buf
    }

    /// Restores a raw dump from [`Gba::snapshot`]. Returns `false` (and does not guarantee
    /// a consistent state) if the data is truncated or does not fit this game.
    pub fn restore(&mut self, data: &[u8]) -> bool {
        let mut r = StateReader::new(data);
        self.cpu.load(&mut r);
        self.bus.load(&mut r);
        r.ok()
    }

    /// State ready to be written to a file: header, checksum, ROM identification.
    pub fn save_state(&self) -> Vec<u8> {
        state::wrap(&self.snapshot(), self.bus.cart.rom_crc())
    }

    /// Loads a state from a file. On an error (another game, a damaged file) the emulator is unchanged.
    pub fn load_state(&mut self, file: &[u8]) -> Result<(), String> {
        let payload = state::unwrap(file, self.bus.cart.rom_crc())?;
        // First remember the current state, to be able to go back if the data turns out to be inconsistent.
        let backup = self.snapshot();
        if self.restore(payload) {
            Ok(())
        } else {
            self.restore(&backup);
            Err("the state file doesn't match this emulator version".into())
        }
    }

    /// Connects the system clock for the cartridge RTC (games like Pokémon Emerald).
    pub fn set_rtc_clock(&mut self, clock: crate::rtc::Clock) {
        self.bus.cart.set_rtc_clock(clock);
    }

    /// Contents of the save memory, if it has changed since the last call.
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

    /// Read-only: video memory (for the frontend's diagnostic tools).
    pub fn video_memory(&self) -> VideoMemory<'_> {
        VideoMemory {
            palette: &self.bus.palette,
            vram: &self.bus.vram,
            oam: &self.bus.oam,
            io: &self.bus.io,
        }
    }

    /// Hides PPU layers for diagnostics: bits 8–12 of the mask correspond to BG0–3 and OBJ as in DISPCNT.
    pub fn set_layer_mask(&mut self, mask: u16) {
        self.bus.ppu.layer_mask = mask | 0xE0FF;
    }

    /// Turns on skipping the drawing of pixels (e.g. in turbo frames that nobody will see). The PPU clock,
    /// interrupts and DMA work as usual: the game sees no difference, only the picture is out of date.
    pub fn set_skip_render(&mut self, skip: bool) {
        self.bus.ppu.skip_render = skip;
    }

    /// Data from the cartridge header: title, game code, publisher (GBATEK: GBA Cartridge Header).
    /// Whether the rumble motor in the cartridge is on now (Drill Dozer, WarioWare: Twisted!).
    pub fn rumble_active(&self) -> bool {
        self.bus.cart.rumble_active()
    }

    pub fn rom_info(&self) -> RomInfo {
        self.bus.cart.info()
    }

    /// Read without side effects for diagnostic tools.
    pub fn peek32(&mut self, addr: u32) -> u32 {
        let cycles = self.bus.cycles;
        let armed = std::mem::take(&mut self.bus.dma_armed); // a peek must not start DMA
        let v = self.bus.read32(addr);
        self.bus.dma_armed = armed;
        self.bus.cycles = cycles;
        v
    }
}
