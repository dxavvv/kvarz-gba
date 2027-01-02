//! GBA system bus: memory map, I/O registers, interrupt controller,
//! timers, DMA and access timing. It also holds the PPU and APU, because they
//! read the I/O registers and generate interrupts.

use crate::apu::Apu;
use crate::bus::Bus;
use crate::cart::Cartridge;
use crate::ppu::{CYCLES_LINE, CYCLES_VISIBLE, HEIGHT, LINES_TOTAL, Ppu, WIDTH};
use crate::state::{Snapshot, StateReader, StateWriter};

// IE/IF bits.
pub const IRQ_VBLANK: u16 = 1 << 0;
pub const IRQ_HBLANK: u16 = 1 << 1;
pub const IRQ_VCOUNT: u16 = 1 << 2;
pub const IRQ_TIMER0: u16 = 1 << 3;
pub const IRQ_SERIAL: u16 = 1 << 7;
pub const IRQ_DMA0: u16 = 1 << 8;
pub const IRQ_KEYPAD: u16 = 1 << 12;

const IO_SIZE: usize = 0x400;
const FIFO_A_ADDR: u32 = 0x0400_00A0;
/// Delay (cycles) between the condition IME && IE & IF being met and the CPU noticing it.
/// The CPU decides about entering an interrupt from the state at the previous instruction boundary,
/// so the duration of the last instruction is added to this number (see `irq_pending`).
const IRQ_DELAY: u32 = 3;
/// Timer prescaler divisors (1, 64, 256, 1024) as shifts.
const PRESCALER_SHIFT: [u32; 4] = [0, 6, 8, 10];
/// How many cycles after enabling an immediate DMA the bus still belongs to the CPU.
const DMA_START_DELAY: u64 = 2;
/// Capacity of the cartridge prefetch buffer in bytes: 8 halfwords (GBATEK: "Game Pak Prefetch").
const PREFETCH_CAPACITY: u32 = 16;

#[derive(Default, Clone, Copy)]
struct Timer {
    counter: u16,
    /// Cycles collected, not enough for a full prescaler tick.
    acc: u32,
    enabled: bool,
    /// Start delay cycles: once enabled, the timer begins counting only after them.
    delay: u32,
}

#[derive(Default, Clone, Copy)]
struct Dma {
    src: u32,
    dst: u32,
    count: u32,
    active: bool,
    /// The last value transferred (32 bits; a 16-bit transfer stores it duplicated). Reading
    /// from an inaccessible source (BIOS) returns this value instead of data (nba hw-test: dma/latch).
    latch: u32,
}

pub struct SysBus {
    bios: Vec<u8>,
    ewram: Vec<u8>,
    iwram: Vec<u8>,
    pub(crate) io: Vec<u8>,
    pub(crate) palette: Vec<u8>,
    pub(crate) vram: Vec<u8>,
    pub(crate) oam: Vec<u8>,
    pub cart: Cartridge,
    pub ppu: Ppu,
    pub apu: Apu,

    ie: u16,
    if_: u16,
    ime: bool,
    waitcnt: u16,
    /// An opcode fetch is in progress (not a data access).
    code_fetch: bool,
    /// The last ROM access was a data access: the next code fetch is non-sequential.
    rom_data_last: bool,
    /// Pressed buttons (1 = pressed), bits 0..9 as in KEYINPUT.
    keys: u16,
    pub halted: bool,
    timers: [Timer; 4],
    dma: [Dma; 4],

    /// Cycles used since the last `sync` (memory accesses + internal CPU cycles).
    pub cycles: u32,
    next_seq: u32,
    /// The last opcode fetched from the BIOS: this is what code outside the BIOS reads from it.
    bios_latch: u32,
    /// Whether the last opcode fetch was from the BIOS (reads of the BIOS are then allowed).
    pc_in_bios: bool,
    /// Whether the last opcode fetch was from ROM. Not part of the save state: the next fetch sets it.
    pc_in_rom: bool,
    /// Set on entering VBlank: the "frame ready" signal.
    pub frame_ready: bool,

    /// Since when (in cycles since start) the interrupt condition has been met, and whether it is met now.
    irq_since: u64,
    irq_raw: bool,
    /// Cost of returning from a BIOS function that put the CPU to sleep, paid after waking up.
    pub wake_cost: u32,
    /// Threshold of collected cycles after which the peripherals must be synchronised (the nearest event of
    /// the PPU, a timer or SIO). 0 = recompute at once. Not part of the save state.
    deadline: u32,
    /// Cycle counter.
    pub now: u64,
    /// Whether the last bus access was to ROM (see `is_sequential`).
    last_was_rom: bool,
    /// Internal address counter of the cartridge (address of the last halfword transferred by DMA).
    rom_latch: u32,
    /// Forced sequentiality of the next access (DMA works it out itself).
    seq_override: Option<bool>,
    /// Channels in immediate mode waiting to take over the bus (bit mask).
    pub dma_armed: u8,
    /// The moment (in cycles since start) from which the waiting DMA may take over the bus.
    dma_due: u64,
    /// A DMA transfer is in progress; triggers of other channels wait in the queue meanwhile.
    in_dma: bool,
    dma_pending: u8,
    dma_sound_pending: [bool; 2],
    /// Until when the channel's last transfer runs (in cycles since start). We count it at once as a whole,
    /// so this is where it shows that a PPU event fell while it was still running.
    dma_busy_until: [u64; 4],
    /// Set when a single catch-up of cycles takes longer than a frame: channels that trigger each
    /// other would add work without end and `run_frame` would never return.
    dma_hold: bool,
    /// How many cycles the PPU still has to catch up relative to `now`.
    ppu_lag: u64,
    /// The last fetched opcode: this is what a read from an unused address returns (open bus).
    open_bus: u32,
    /// Whether the keypad interrupt condition is met (the interrupt is raised by the rising edge).
    key_irq: bool,
    /// Cycles until the end of the serial transfer in progress (0 = no transfer).
    sio_countdown: u32,
    /// The link with the other console is on (see `link.rs`); not part of the save state.
    pub(crate) link_on: bool,
    /// Role on the cable: `true` = child (client), `false` = parent (host). The game reads it from SIOCNT.
    pub(crate) link_child: bool,
    /// Our own transfer (master) started and waiting for a response.
    pub(crate) link_waiting: bool,
    pub(crate) link_tx: Option<crate::link::LinkTransfer>,
    /// ROM prefetch buffer: whether the stream is active, the address of its first opcode, how many opcodes
    /// have been fetched, the cycles left until the next one and the size of an opcode (ARM or Thumb).
    pf_active: bool,
    pf_head: u32,
    pf_len: u32,
    pf_left: u32,
    pf_width: u32,
}

impl SysBus {
    pub fn new(rom: Vec<u8>, bios: Vec<u8>) -> Self {
        let mut bios = bios;
        bios.resize(0x4000, 0);
        let mut bus = Self {
            bios,
            ewram: vec![0; 0x4_0000],
            iwram: vec![0; 0x8000],
            io: vec![0; IO_SIZE],
            palette: vec![0; 0x400],
            vram: vec![0; 0x1_8000],
            oam: vec![0; 0x400],
            cart: Cartridge::new(rom),
            ppu: Ppu::new(),
            apu: Apu::new(),
            ie: 0,
            if_: 0,
            ime: false,
            waitcnt: 0,
            code_fetch: false,
            rom_data_last: false,
            keys: 0,
            halted: false,
            timers: [Timer::default(); 4],
            dma: [Dma::default(); 4],
            cycles: 0,
            next_seq: u32::MAX,
            bios_latch: 0xE129_F000, // value after system start (0xDC+8)
            pc_in_bios: false,
            pc_in_rom: false,
            frame_ready: false,
            open_bus: 0,
            in_dma: false,
            last_was_rom: false,
            rom_latch: 0,
            seq_override: None,
            dma_armed: 0,
            dma_due: 0,
            dma_pending: 0,
            dma_sound_pending: [false; 2],
            dma_busy_until: [0; 4],
            ppu_lag: 0,
            dma_hold: false,
            irq_since: 0,
            irq_raw: false,
            now: 0,
            wake_cost: 0,
            deadline: 0,
            key_irq: false,
            sio_countdown: 0,
            link_on: false,
            link_child: false,
            link_waiting: false,
            link_tx: None,
            pf_active: false,
            pf_head: 0,
            pf_len: 0,
            pf_left: 0,
            pf_width: 2,
        };
        // Register state after the BIOS: BG2/BG3 affine matrices = identity, SOUNDBIAS = 0x200.
        for reg in [0x20, 0x26, 0x30, 0x36] {
            bus.io[reg..reg + 2].copy_from_slice(&0x100u16.to_le_bytes());
        }
        bus.io[0x88..0x8A].copy_from_slice(&0x200u16.to_le_bytes());
        bus.io[0..2].copy_from_slice(&0x0080u16.to_le_bytes());
        bus.io[0x300] = 1; // POSTFLG: the BIOS has finished booting
        bus
    }

    // ---- buttons ----------------------------------------------------------------

    /// Sets the state of the buttons (bit = 1 → pressed). May raise the keypad interrupt.
    pub fn set_keys(&mut self, pressed: u16) {
        self.keys = pressed & 0x3FF;
        self.update_keypad_irq();
    }

    /// Keypad interrupt (KEYCNT): OR or AND of the selected buttons. It is raised
    /// only when the condition changes from false to true, not every frame while a button is held.
    fn update_keypad_irq(&mut self) {
        let keycnt = self.io16(0x132);
        let mask = keycnt & 0x3FF;
        let hit = keycnt & 0x4000 != 0
            && mask != 0
            && if keycnt & 0x8000 != 0 {
                self.keys & mask == mask
            } else {
                self.keys & mask != 0
            };
        if hit && !self.key_irq {
            self.raise_irq(IRQ_KEYPAD);
        }
        self.key_irq = hit;
    }

    // ---- interrupts ----------------------------------------------------------------

    pub fn raise_irq(&mut self, bit: u16) {
        self.raise_irq_at(bit, self.now + self.cycles as u64);
    }

    /// Raises an interrupt at the moment `at`, which may lie inside the instruction that has just been executed:
    /// the CPU then sees it that much earlier.
    fn raise_irq_at(&mut self, bit: u16, at: u64) {
        self.if_ |= bit;
        // Reads and writes of I/O see the peripherals a cycle apart (see `sync_before_io`), hence the 1.
        self.irq_inputs_changed(at + 1);
    }

    /// Whether any enabled interrupt is raised (wakes from Halt regardless of IME).
    pub fn wake_pending(&self) -> bool {
        self.ie & self.if_ != 0
    }

    // ---- time -------------------------------------------------------------------------

    /// Advances the clock of the peripherals by all collected cycles (including those that
    /// DMA adds along the way).
    pub fn sync(&mut self) {
        let held = self.dma_hold;
        let mut spent = 0u64;
        while self.cycles > 0 {
            let c = std::mem::take(&mut self.cycles);
            spent += u64::from(c);
            self.dma_hold |= spent > u64::from(CYCLES_LINE) * u64::from(LINES_TOTAL);
            self.advance(c);
        }
        self.dma_hold = held;
        self.deadline = 0; // the state of the peripherals has changed: the threshold is recomputed in `sync_if_due`
    }

    /// Synchronises the peripherals only when something can happen: the nearest event is
    /// due or the IRQ signal is active (every cycle then counts, because the CPU takes the
    /// interrupt after a precisely defined delay). The result is identical to synchronising
    /// after every instruction; the peripherals are simply not computed while nobody observes them
    /// (I/O reads and video writes synchronise by themselves).
    #[inline]
    pub fn sync_if_due(&mut self) {
        if self.cycles >= self.deadline || (self.ime && self.ie & self.if_ != 0) {
            self.sync();
            self.deadline = self.cycles_until_event();
        }
    }

    /// An access to I/O registers sees the state of the peripherals at the moment of the access, not before the
    /// whole instruction: reading a clock/timer/VCOUNT counts cycles up to the beginning of the access cycle, and a
    /// write works after its end. Without this, timers would "lag" by the length of the current instruction.
    #[inline]
    fn sync_before_io(&mut self, addr: u32) {
        if addr >> 24 == 4 {
            self.sync();
        }
    }

    /// A read from an empty address sees what is on the bus, including a value from a DMA that
    /// was triggered during the current instruction, so the PPU must be brought up to date first.
    #[inline]
    fn sync_before_open_bus(&mut self, addr: u32) {
        if addr >= 0x1000_0000 && !self.in_dma {
            self.sync();
        }
    }

    /// A write to palette/VRAM/OAM during a visible line must hit the PPU at the "right"
    /// pixel, so the clock of the peripherals then catches up with the current cycle (as on I/O writes).
    #[inline]
    fn sync_before_video_write(&mut self, addr: u32) {
        if (5..=7).contains(&(addr >> 24)) && (self.ppu.vcount as usize) < HEIGHT {
            self.sync();
        }
    }

    /// How many cycles can safely be skipped while the CPU sleeps: until the nearest event that
    /// could raise an interrupt (end of a PPU line phase, timer overflow, end of an SIO transfer).
    pub fn cycles_until_event(&self) -> u32 {
        let mut n = Self::next_ppu_event(self.ppu.cycle) - self.ppu.cycle;
        for i in 0..4 {
            let ctl = self.timer_control(i);
            if ctl & 0x80 == 0 || (ctl & 4 != 0 && i > 0) {
                continue;
            }
            let t = &self.timers[i];
            let until = (((0x1_0000 - t.counter as u32) << PRESCALER_SHIFT[(ctl & 3) as usize])
                - t.acc)
                + t.delay;
            n = n.min(until);
        }
        if self.sio_countdown > 0 {
            n = n.min(self.sio_countdown);
        }
        n.max(1)
    }

    /// How many more cycles pass before a raised interrupt becomes visible to the CPU.
    pub fn cycles_until_irq_visible(&self) -> u32 {
        if !(self.ime && self.ie & self.if_ != 0) {
            return 0;
        }
        let visible = self.irq_since + u64::from(IRQ_DELAY);
        visible.saturating_sub(self.now + self.cycles as u64) as u32
    }

    /// Time in which the CPU does not touch the bus at all; the cartridge prefetcher keeps working.
    pub fn sleep(&mut self, cycles: u32) {
        self.cycles += cycles;
        self.prefetch_advance(cycles);
    }

    fn advance(&mut self, cycles: u32) {
        self.now += cycles as u64;
        self.advance_ppu(cycles);
        self.advance_timers(cycles);
        self.advance_sio(cycles);
        self.apu.advance(cycles, &self.io);
    }

    /// Called after a change of IE/IF/IME at the moment `at`: a newly met condition needs `IRQ_DELAY` cycles to
    /// reach the CPU, no matter whether the hardware or a write met it.
    fn irq_inputs_changed(&mut self, at: u64) {
        let raw = self.ime && self.ie & self.if_ != 0;
        if raw && !self.irq_raw {
            self.irq_since = at;
        }
        self.irq_raw = raw;
    }

    // ---- serial port (SIO) ------------------------------------------------------------------

    /// Write to SIOCNT. Without a cable we emulate a lone console: a transfer with the internal
    /// clock takes as long as on hardware, and the received data is all ones (the SI line
    /// is pulled up). Thanks to this, games that wait for the end of a transfer do not hang.
    fn sio_control_written(&mut self) {
        let cnt = self.io16(0x128);
        if cnt & 0x80 == 0 {
            self.sio_countdown = 0; // clearing the Start bit aborts the transfer
            self.link_waiting = false;
            self.link_tx = None;
            return;
        }
        if self.link_on && self.link_start(cnt) {
            return;
        }
        if self.sio_countdown != 0 || self.io16(0x134) & 0x8000 != 0 {
            return; // a transfer is already in progress or the port works as GPIO/JOY
        }
        self.sio_countdown = match (cnt >> 12) & 3 {
            // Normal 8/32 bit: 256 kHz (64 cycles/bit) or 2 MHz (8 cycles/bit).
            mode @ (0 | 1) if cnt & 1 != 0 => {
                let bits = if mode == 0 { 8 } else { 32 };
                bits * if cnt & 2 != 0 { 8 } else { 64 }
            }
            // Multi-player without a partner: a frame of 18 bits at 9600/38400/57600/115200 bd and another
            // 512 cycles of waiting for the silent players (mGBA suite: SIO timing).
            2 => 18 * [1748, 437, 291, 146][(cnt & 3) as usize] + 512,
            _ => 0, // external clock and UART: without a partner nothing will happen
        };
    }

    /// With the link on, the master's transfer (internal clock in Normal, every start in Multi) does not
    /// run locally but waits for a response from the frontend. Returns `true` if it took over the start.
    fn link_start(&mut self, cnt: u16) -> bool {
        use crate::link::{LinkMode, LinkTransfer};
        if self.link_waiting || self.io16(0x134) & 0x8000 != 0 {
            return true;
        }
        let Some(mode) = LinkMode::from_bits(cnt >> 12) else {
            return false;
        };
        if mode == LinkMode::Multi && self.link_child {
            // GBATEK: in Multi-Player mode only the parent starts a transfer; for the child the Start bit
            // is set by the hardware, so its own write does nothing.
            self.io[0x128] &= !0x80;
            return true;
        }
        let internal = cnt & 1 != 0;
        if mode != LinkMode::Multi && !internal {
            return true; // slave in Normal mode: waits for the master's clock (armed)
        }
        let data = match mode {
            LinkMode::Normal8 => u32::from(self.io[0x12A]),
            LinkMode::Normal32 => u32::from_le_bytes([
                self.io[0x120],
                self.io[0x121],
                self.io[0x122],
                self.io[0x123],
            ]),
            LinkMode::Multi => u32::from(u16::from_le_bytes([self.io[0x12A], self.io[0x12B]])),
        };
        self.link_waiting = true;
        self.link_tx = Some(LinkTransfer { mode, data });
        true
    }

    /// SIOCNT as read. In Multi-Player mode with a cable connected, bits 2–3 are the terminal
    /// lines (GBATEK): SI (bit 2) = 0 parent / 1 child, SD (bit 3) = 1 "all
    /// consoles ready". Games check them before they start a transfer at all.
    fn siocnt_read(&self) -> u16 {
        let cnt = self.io16(0x128);
        if self.link_on && (cnt >> 12) & 3 == 2 {
            (cnt & !0x000C) | 0x0008 | u16::from(self.link_child) << 2
        } else {
            cnt
        }
    }

    #[cfg(test)]
    pub(crate) fn advance_sio_for_test(&mut self, cycles: u32) {
        self.advance_sio(cycles);
    }

    fn advance_sio(&mut self, cycles: u32) {
        if self.sio_countdown == 0 {
            return;
        }
        if cycles < self.sio_countdown {
            self.sio_countdown -= cycles;
            return;
        }
        let at = self.now - u64::from(cycles - self.sio_countdown);
        self.sio_countdown = 0;
        let cnt = self.io16(0x128);
        match (cnt >> 12) & 3 {
            0 => self.io[0x12A] = 0xFF,
            1 => self.io[0x120..0x124].fill(0xFF),
            _ => {
                // Multi-player: SIOMULTI0 = own data, the other players are silent (0xFFFF).
                let send = [self.io[0x12A], self.io[0x12B]];
                self.io[0x120..0x122].copy_from_slice(&send);
                self.io[0x122..0x128].fill(0xFF);
                self.io[0x128] &= !0x30; // player number = 0 (master)
            }
        }
        self.io[0x128] &= !0x80;
        if cnt & 0x4000 != 0 {
            self.raise_irq_at(IRQ_SERIAL, at);
        }
    }

    fn advance_ppu(&mut self, cycles: u32) {
        let mut left = cycles;
        self.ppu_lag += u64::from(cycles);
        while left > 0 {
            let boundary = Self::next_ppu_event(self.ppu.cycle);
            let step = left.min(boundary - self.ppu.cycle);
            self.ppu.cycle += step;
            left -= step;
            self.ppu_lag -= u64::from(step);
            match self.ppu.cycle {
                Ppu::LATCH_CYCLE => self.ppu.latch_dispcnt(&self.io),
                CYCLES_VISIBLE => self.enter_hblank(),
                CYCLES_LINE => self.next_line(),
                _ => {}
            }
        }
    }

    /// The nearest cycle of the line in which the PPU has something to do (HBlank, end of line).
    fn next_ppu_event(cycle: u32) -> u32 {
        if cycle < Ppu::LATCH_CYCLE {
            Ppu::LATCH_CYCLE
        } else if cycle < CYCLES_VISIBLE {
            CYCLES_VISIBLE
        } else {
            CYCLES_LINE
        }
    }

    /// Draws the pixels of the current line that have left the PPU by now. Called just
    /// before a change of a register/memory that the PPU sees mid-line. Assumes a synchronised PPU.
    fn ppu_catch_up(&mut self) {
        if (self.ppu.vcount as usize) < HEIGHT && !self.ppu.hblank {
            let x = Ppu::pixels_ready(self.ppu.cycle);
            self.ppu
                .render_span(x, &self.io, &self.palette, &self.vram, &self.oam);
        }
    }

    fn enter_hblank(&mut self) {
        self.ppu.hblank = true;
        if (self.ppu.vcount as usize) < HEIGHT {
            self.ppu
                .render_span(WIDTH, &self.io, &self.palette, &self.vram, &self.oam);
            self.dma_trigger(2);
        }
        if self.io[4] & 0x10 != 0 {
            self.raise_irq_at(IRQ_HBLANK, self.now - self.ppu_lag);
        }
    }

    fn next_line(&mut self) {
        if (self.ppu.vcount as usize) < HEIGHT {
            self.ppu.advance_refs(&self.io); // reference points of BG2/BG3 for the next line
        }
        self.ppu.cycle = 0;
        self.ppu.hblank = false;
        self.ppu.begin_line();
        self.ppu.vcount = (self.ppu.vcount + 1) % LINES_TOTAL;
        match self.ppu.vcount {
            160 => {
                self.frame_ready = true;
                if self.io[4] & 0x08 != 0 {
                    self.raise_irq_at(IRQ_VBLANK, self.now - self.ppu_lag);
                }
                self.dma_trigger(1);
            }
            0 => self.ppu.latch_refs(&self.io),
            _ => {}
        }
        if self.ppu.vcount == self.io[5] as u16 && self.io[4] & 0x20 != 0 {
            self.raise_irq_at(IRQ_VCOUNT, self.now - self.ppu_lag);
        }
    }

    fn dispstat(&self) -> u16 {
        let v = self.ppu.vcount;
        let mut s = u16::from_le_bytes([self.io[4] & 0x38, self.io[5]]);
        if (160..227).contains(&v) {
            s |= 1;
        }
        if self.ppu.hblank {
            s |= 2;
        }
        if v == self.io[5] as u16 {
            s |= 4;
        }
        s
    }

    // ---- timers ------------------------------------------------------------------------

    fn timer_control(&self, i: usize) -> u8 {
        self.io[0x102 + i * 4]
    }

    fn timer_reload(&self, i: usize) -> u16 {
        self.io16(0x100 + i * 4)
    }

    fn advance_timers(&mut self, cycles: u32) {
        for i in 0..4 {
            let ctl = self.timer_control(i);
            if ctl & 0x80 == 0 || (ctl & 4 != 0 && i > 0) {
                continue; // disabled or counting overflows of the previous one
            }
            let shift = PRESCALER_SHIFT[(ctl & 3) as usize];
            let t = &mut self.timers[i];
            let burned = t.delay.min(cycles);
            t.delay -= burned;
            t.acc += cycles - burned;
            let ticks = t.acc >> shift;
            t.acc &= (1 << shift) - 1;
            if ticks > 0 {
                let since_tick = u64::from(t.acc);
                self.timer_tick(i, ticks, shift, self.now - since_tick);
            }
        }
    }

    /// Counts `ticks`, the last of which fell at the moment `at`; they are `1 << shift` cycles apart.
    fn timer_tick(&mut self, i: usize, ticks: u32, shift: u32, at: u64) {
        let reload = self.timer_reload(i) as u32;
        let total = self.timers[i].counter as u32 + ticks;
        if total <= 0xFFFF {
            self.timers[i].counter = total as u16;
            return;
        }
        let period = 0x1_0000 - reload;
        let over = total - 0x1_0000;
        let overflows = 1 + over / period;
        self.timers[i].counter = (reload + over % period) as u16;
        // The moment of the last overflow, and for the first one of a batch the periods before it.
        let last = at - (u64::from(over % period) << shift);
        let first = last.saturating_sub((u64::from(overflows - 1) * u64::from(period)) << shift);
        self.timer_overflow(i, overflows, first, last);
    }

    fn timer_overflow(&mut self, i: usize, n: u32, first: u64, last: u64) {
        if self.timer_control(i) & 0x40 != 0 {
            self.raise_irq_at(IRQ_TIMER0 << i, first);
        }
        if i < 2 {
            for _ in 0..n.min(64) {
                let need = self.apu.on_timer_overflow(i, &self.io);
                for (f, &want) in need.iter().enumerate() {
                    if want {
                        self.dma_sound_request(f, last);
                    }
                }
            }
        }
        if i < 3 {
            let next = i + 1;
            let ctl = self.timer_control(next);
            if ctl & 0x84 == 0x84 {
                // Several overflows at once only come from periods of a few cycles, so their spacing is ignored.
                self.timer_tick(next, n, 0, last);
            }
        }
    }

    fn timer_control_written(&mut self, i: usize) {
        let enabled = self.timer_control(i) & 0x80 != 0;
        if enabled && !self.timers[i].enabled {
            self.timers[i].counter = self.timer_reload(i);
            // The first tick comes only a cycle after the write (test timer/start-stop from nba hw-test).
            self.timers[i].delay = 1;
            // The prescaler is a shared clock divider that runs from the start of the console: a timer
            // enabled in the middle of a period gets its first tick earlier (mGBA: timer count-up).
            let mask = (1 << PRESCALER_SHIFT[(self.timer_control(i) & 3) as usize]) - 1;
            self.timers[i].acc = (self.now + self.cycles as u64 + 1) as u32 & mask;
        }
        self.timers[i].enabled = enabled;
    }

    // ---- DMA -----------------------------------------------------------------------------

    fn dma_reg(&self, ch: usize, off: usize) -> usize {
        0xB0 + ch * 12 + off
    }

    fn dma_control(&self, ch: usize) -> u16 {
        self.io16(self.dma_reg(ch, 10))
    }

    fn dma_control_written(&mut self, ch: usize) {
        let ctl = self.dma_control(ch);
        if ctl & 0x8000 == 0 {
            self.dma[ch].active = false;
            self.dma_armed &= !(1 << ch);
            return;
        }
        if self.dma[ch].active {
            return; // already enabled: changing other bits does not reload the addresses
        }
        let src_mask = if ch == 0 { 0x07FF_FFFF } else { 0x0FFF_FFFF };
        let dst_mask = if ch == 3 { 0x0FFF_FFFF } else { 0x07FF_FFFF };
        let count = self.dma_count_register(ch);
        let d = &mut self.dma[ch];
        d.active = true;
        d.src = u32::from_le_bytes(
            self.io[0xB0 + ch * 12..0xB0 + ch * 12 + 4]
                .try_into()
                .unwrap(),
        ) & src_mask;
        d.dst = u32::from_le_bytes(
            self.io[0xB4 + ch * 12..0xB4 + ch * 12 + 4]
                .try_into()
                .unwrap(),
        ) & dst_mask;
        d.count = count;
        if (ctl >> 12) & 3 == 0 {
            // DMA starts only 2 cycles after the write; until then the bus belongs to the CPU
            // (mGBA suite: in code from IWRAM the next instruction still gets executed).
            self.arm_dma(ch, self.now + self.cycles as u64);
        }
    }

    /// The channel was triggered at the moment `at`; it takes the bus over after the start delay,
    /// at the next access of the CPU. Until then the CPU works normally.
    fn arm_dma(&mut self, ch: usize, at: u64) {
        let due = at + DMA_START_DELAY;
        if self.dma_armed == 0 || due < self.dma_due {
            self.dma_due = due;
        }
        self.dma_armed |= 1 << ch;
    }

    /// Called before every CPU access to the bus: a waiting DMA takes it over once the delay has passed.
    /// An event that is due in the middle of an instruction can start one, hence the synchronisation.
    #[inline]
    fn poll_dma(&mut self) {
        if self.cycles >= self.deadline && self.deadline != 0 && !self.in_dma {
            self.sync();
        }
        if self.dma_armed != 0 && !self.in_dma && self.now + self.cycles as u64 >= self.dma_due {
            self.flush_dma();
        }
    }

    /// Runs all waiting channels at once (in order of priority).
    pub fn flush_dma(&mut self) {
        if self.in_dma {
            return;
        }
        let armed = std::mem::take(&mut self.dma_armed);
        for ch in 0..4 {
            if armed >> ch & 1 != 0 && self.dma[ch].active {
                let sound = (1..=2).contains(&ch) && (self.dma_control(ch) >> 12) & 3 == 3;
                self.run_dma(ch, sound);
            }
        }
    }

    /// Runs the waiting channels without a CPU access: time passes until the end of the start delay.
    pub fn sleep_until_dma(&mut self) {
        if self.dma_armed != 0 {
            let now = self.now + self.cycles as u64;
            self.sleep(self.dma_due.saturating_sub(now) as u32);
            self.flush_dma();
        }
    }

    fn dma_count_register(&self, ch: usize) -> u32 {
        let raw = self.io16(self.dma_reg(ch, 8)) as u32;
        let max = if ch == 3 { 0x1_0000 } else { 0x4000 };
        let raw = if ch == 3 { raw } else { raw & 0x3FFF };
        if raw == 0 { max } else { raw }
    }

    /// Runs the channels waiting for the given event (1 = VBlank, 2 = HBlank).
    fn dma_trigger(&mut self, timing: u16) {
        if self.dma_hold {
            return;
        }
        if self.in_dma {
            self.dma_pending |= 1 << timing; // another transfer is in progress; the channel starts after it ends
            return;
        }
        let at = self.now - self.ppu_lag;
        for ch in 0..4 {
            // A trigger during the channel's own transfer is lost, as on hardware. Without this a DMA
            // longer than a line would fire on its own pending cycles without end.
            if self.dma[ch].active
                && (self.dma_control(ch) >> 12) & 3 == timing
                && at >= self.dma_busy_until[ch]
            {
                self.arm_dma(ch, at);
            }
        }
    }

    /// Data request from FIFO `fifo` (0 = A, 1 = B) at the moment `at`: starts DMA1/DMA2 in special mode.
    fn dma_sound_request(&mut self, fifo: usize, at: u64) {
        if self.in_dma {
            self.dma_sound_pending[fifo] = true;
            return;
        }
        let target = FIFO_A_ADDR + fifo as u32 * 4;
        for ch in 1..=2 {
            if self.dma[ch].active
                && (self.dma_control(ch) >> 12) & 3 == 3
                && self.dma[ch].dst == target
            {
                self.arm_dma(ch, at);
            }
        }
    }

    /// Runs the channels whose trigger came during another transfer (`finished`).
    fn run_pending_dma(&mut self, finished: usize) {
        let pending = std::mem::take(&mut self.dma_pending);
        let sound = std::mem::take(&mut self.dma_sound_pending);
        let now = self.now + self.cycles as u64;
        for ch in (0..4).filter(|&ch| ch != finished) {
            let timing = (self.dma_control(ch) >> 12) & 3;
            if self.dma[ch].active && matches!(timing, 1 | 2) && pending >> timing & 1 != 0 {
                self.arm_dma(ch, now - DMA_START_DELAY); // the delay passed during the other transfer
            }
        }
        for fifo in (0..2).filter(|&f| sound[f]) {
            self.dma_sound_request(fifo, now - DMA_START_DELAY);
        }
    }

    /// Source read by DMA. Addresses below 0x02000000 (BIOS) are unreadable for DMA:
    /// they return the channel's latch and do not change it; any other read refreshes the latch.
    /// `seq` says whether the ROM access is sequential (see `run_dma`).
    fn dma_read(&mut self, ch: usize, src: u32, word: bool, seq: bool) -> u32 {
        let (addr, size) = if word { (src & !3, 4) } else { (src & !1, 2) };
        if addr < 0x0200_0000 {
            self.cycles += self.access_cost(addr, size);
            return self.dma[ch].latch;
        }
        let mut v = if word {
            self.read32(addr)
        } else {
            let half = self.read16(addr) as u32;
            half | half << 16
        };
        if (8..=0xC).contains(&(addr >> 24)) {
            // The cartridge has its own address counter: a sequential read gives the data at counter + 2,
            // not at the address from the bus (nba hw-test: dma/burst-into-tears; after a write to ROM
            // the next read "continues" from the address of the write).
            let base = if seq {
                self.rom_latch.wrapping_add(2)
            } else {
                addr
            };
            if word {
                let (lo, hi) = (self.read16_raw(base), self.read16_raw(base.wrapping_add(2)));
                v = lo as u32 | (hi as u32) << 16;
                self.rom_latch = base.wrapping_add(2);
            } else {
                let half = self.read16_raw(base) as u32;
                v = half | half << 16;
                self.rom_latch = base;
            }
        }
        self.dma[ch].latch = v;
        v
    }

    /// Whether the next DMA access to ROM (after the first) can be sequential: the cartridge counter
    /// must not cross a 128 KiB boundary.
    fn rom_counter_seq(&self) -> bool {
        self.rom_latch.wrapping_add(2) & 0x1_FFFF != 0
    }

    /// Sets whether the next access at `addr` is to be counted as sequential (applies only to ROM).
    fn set_dma_seq(&mut self, _addr: u32, seq: bool) {
        self.seq_override = Some(seq); // DMA applies the 128 KiB rule itself, on the cartridge counter
    }

    fn run_dma(&mut self, ch: usize, sound: bool) {
        let ctl = self.dma_control(ch);
        let word = ctl & 0x400 != 0 || sound;
        let size: u32 = if word { 4 } else { 2 };
        let dst_ctl = (ctl >> 5) & 3;
        let src_ctl = (ctl >> 7) & 3;
        let Dma {
            mut src,
            mut dst,
            count,
            ..
        } = self.dma[ch];
        let n = if sound { 4 } else { count };
        let began = self.now + self.cycles as u64;
        let began_on_screen = began - self.ppu_lag;

        if ch == 3 && (src >> 24 == 0xD || dst >> 24 == 0xD) {
            self.cart.eeprom_dma_hint(count);
        }
        // One internal cycle before the first read and one after the last write (GBATEK:
        // 2I). The start delay has already passed in `poll_dma`.
        self.cycles += 1;
        self.prefetch_advance(1);

        let step = |addr: u32, mode: u16| match mode {
            1 => addr.wrapping_sub(size),
            2 => addr,
            _ => addr.wrapping_add(size),
        };
        let dst_mode = if sound { 2 } else { dst_ctl };
        self.in_dma = true;
        // The cartridge has its own address counter. The first ROM access in a transfer (a read takes
        // precedence over a write) is non-sequential and sets the counter; the next ones are sequential:
        // the counter grows by the size (regardless of the direction of the DMA addresses), and when its 17 low
        // bits are zero (crossing a 128 KiB boundary) the access is non-sequential again
        // (nba hw-test: bus/128kb-boundary, dma/burst-into-tears).
        let mut did_rom = false;
        let mut first_unit = true;
        let mut on_bus = None;
        for _ in 0..n {
            let (mut src_first, mut dst_first) = (false, false);
            if !did_rom {
                if src >= 0x0800_0000 {
                    src_first = true;
                    did_rom = true;
                } else if dst >= 0x0800_0000 {
                    dst_first = true;
                    did_rom = true;
                }
            }
            if first_unit && src_first && src & 0x1_FFFF == 0 && src & 0x01FE_0000 != 0 {
                // Empirically (hw-test: DMA DEC 0801FFF0): a transfer that begins with a read from
                // an address on a 128 KiB boundary (other than the start of the cartridge) takes 2 cycles longer.
                self.cycles += 2;
            }
            first_unit = false;
            let src_seq = !src_first && self.rom_counter_seq();
            self.set_dma_seq(src & !(size - 1), src_seq);
            let v = self.dma_read(ch, src, word, src_seq);
            on_bus = Some(v);
            let dst_seq = !dst_first && self.rom_counter_seq();
            self.set_dma_seq(dst & !(size - 1), dst_seq);
            if word {
                self.write32(dst & !3, v);
            } else {
                // A 16-bit write takes the lower or upper half of the latch, depending on the address.
                self.write16(dst & !1, (v >> ((dst & 2) * 8)) as u16);
            }
            if (8..=0xC).contains(&(dst >> 24)) {
                self.rom_latch = if dst_seq {
                    self.rom_latch.wrapping_add(size)
                } else {
                    dst & !1
                };
            }
            src = step(src, src_ctl);
            dst = step(dst, dst_mode);
        }
        self.next_seq = u32::MAX; // the first CPU access after DMA is non-sequential
        // The last transferred value stays on the bus: a read from an empty address sees it
        // until the CPU fetches the next opcode (mgba-suite: "DMA Prefetch").
        if let Some(v) = on_bus {
            self.open_bus = v;
        }
        self.in_dma = false;
        self.cycles += 1;
        self.prefetch_advance(1);
        self.dma_busy_until[ch] = began_on_screen + (self.now + self.cycles as u64 - began);
        self.run_pending_dma(ch);

        if ctl & 0x4000 != 0 {
            self.raise_irq(IRQ_DMA0 << ch);
        }
        let timing = (ctl >> 12) & 3;
        if ctl & 0x200 != 0 && timing != 0 {
            // Repeat: counter reloaded, destination address optionally.
            let reload_dst = dst_ctl == 3;
            let dst_mask = if ch == 3 { 0x0FFF_FFFF } else { 0x07FF_FFFF };
            let fresh_dst =
                u32::from_le_bytes(self.io[0xB4 + ch * 12..0xB8 + ch * 12].try_into().unwrap())
                    & dst_mask;
            let new_count = self.dma_count_register(ch);
            let d = &mut self.dma[ch];
            d.src = src;
            d.dst = if reload_dst { fresh_dst } else { dst };
            d.count = new_count;
        } else {
            self.dma[ch].active = false;
            let reg = self.dma_reg(ch, 11);
            self.io[reg] &= 0x7F;
        }
    }

    // ---- I/O registers ----------------------------------------------------------------------

    #[inline]
    fn io16(&self, off: usize) -> u16 {
        u16::from_le_bytes([self.io[off], self.io[off + 1]])
    }

    /// Which bits of a register can be read (GBATEK; agrees with the "I/O read" tests of the mGBA suite).
    /// `None`: a write-only register or an unused word; reading returns "open bus".
    fn io_read_mask(off: usize) -> Option<u16> {
        Some(match off {
            0x08 | 0x0A => 0xDFFF, // BG0CNT/BG1CNT: bit 13 (wrapping) exists only in BG2/BG3
            0x48 | 0x4A => 0x3F3F, // WININ, WINOUT
            0x50 => 0x3FFF,        // BLDCNT
            0x52 => 0x1F1F,        // BLDALPHA
            // Sound: frequencies, lengths and the trigger bit are write-only.
            0x60 => 0x007F,
            0x62 | 0x68 => 0xFFC0,
            0x64 | 0x6C | 0x74 => 0x4000,
            0x70 => 0x00E0,
            0x72 => 0xE000,
            0x78 => 0xFF00,
            0x7C => 0x40FF,
            0x80 => 0xFF77,
            0x82 => 0x770F,
            // Upper halves of words whose lower half exists read as zero.
            0x66 | 0x6A | 0x6E | 0x76 | 0x7A | 0x7E | 0x86 | 0x8A => 0,
            0x136 | 0x142 | 0x15A | 0x206 | 0x20A | 0x302 => 0,
            // DMA: counters read as zero, control registers have unused bits.
            0xB8 | 0xC4 | 0xD0 | 0xDC => 0,
            0xBA | 0xC6 | 0xD2 => 0xF7E0,
            0xDE => 0xFFE0,
            0x10..=0x47 | 0x4C..=0x4F | 0x54..=0x5F | 0x8C..=0x8F | 0xA0..=0xAF => return None,
            0xB0..=0xFF | 0x110..=0x11F | 0x12C..=0x12F | 0x138..=0x13F => return None,
            0x144..=0x14F | 0x15C..=0x1FF | 0x20C..=0x2FF | 0x304..=0x3FF => return None,
            _ => 0xFFFF,
        })
    }

    /// Serial port registers: what is visible depends on the mode selected in RCNT and SIOCNT.
    fn sio_read16(&self, off: usize) -> u16 {
        let cnt = self.io16(0x128);
        let mode = (cnt >> 12) & 3;
        let value = self.io16(off);
        match off {
            // SIOMULTI0–3 / SIODATA32: received data in Multi-Player, data register in Normal-32.
            0x120..=0x126 => match mode {
                2 => value,
                1 if off < 0x124 => value,
                _ => 0,
            },
            0x128 => match mode {
                // UART: receive buffer empty (bit 5), no error and transmitter not busy.
                3 => (cnt & 0x7F8F) | 0x20,
                2 => self.siocnt_read() & 0x7FFF,
                _ => self.siocnt_read() & 0x7F8F,
            },
            0x12A if mode == 3 => 0, // UART: nothing came in
            0x134 => {
                let rcnt = value & 0xC1FF;
                match rcnt >> 14 {
                    3 => rcnt & !0x0003,             // JOY bus
                    2 => rcnt,                       // GPIO
                    _ if mode < 2 => rcnt & !0x000A, // Normal: lines SD and SO low
                    _ => rcnt,
                }
            }
            // The JOY bus is not emulated: only the bits that the game sets itself remain.
            0x140 => value & 0x0040,
            0x150..=0x156 => 0,
            0x158 => value & 0x0030,
            _ => value,
        }
    }

    fn io_read16(&mut self, off: usize) -> u16 {
        let Some(mask) = Self::io_read_mask(off) else {
            return self.open_bus16(0x0400_0000 + off as u32);
        };
        let value = match off {
            0x04 => self.dispstat(),
            0x06 => self.ppu.vcount,
            0x84 => (self.io[0x84] & 0x80) as u16 | self.apu.status() as u16,
            0x120..=0x12A | 0x134 | 0x140 | 0x150..=0x158 => self.sio_read16(off),
            0x90..=0x9E => {
                let o = off - 0x90;
                let lo = self.apu.wave_ram_read(o, &self.io) as u16;
                let hi = self.apu.wave_ram_read(o + 1, &self.io) as u16;
                lo | hi << 8
            }
            0x100 | 0x104 | 0x108 | 0x10C => self.timers[(off - 0x100) / 4].counter,
            0x130 => !self.keys & 0x3FF,
            0x200 => self.ie,
            0x202 => self.if_,
            0x204 => self.waitcnt,
            0x208 => self.ime as u16,
            o if o + 1 < IO_SIZE => self.io16(o),
            _ => 0,
        };
        value & mask
    }

    fn io_read8(&mut self, off: usize) -> u8 {
        let v = self.io_read16(off & !1);
        (v >> ((off & 1) * 8)) as u8
    }

    fn io_write8(&mut self, off: usize, v: u8) {
        if off >= IO_SIZE {
            return;
        }
        if off < 0x56 && !(4..8).contains(&off) && self.io[off] != v {
            self.ppu_catch_up(); // a video register changes mid-line: finish the pixels from before the write
        }
        match off {
            0x04 => self.io[4] = v & 0x38,
            0x06 | 0x07 | 0x130 | 0x131 => {}
            0x28..=0x2F | 0x38..=0x3F => {
                self.io[off] = v;
                // The internal reference point is reloaded at the beginning of the next line
                // (in VBlank: at the beginning of the frame).
                self.ppu.ref_written((off - 0x28) / 0x10, off & 4 != 0);
            }
            0x84 => {
                self.io[off] = v & 0x80;
                self.apu.on_register_write(off, &self.io);
            }
            0x60..=0x8F => {
                self.io[off] = v;
                self.apu.on_register_write(off, &self.io);
            }
            0x90..=0x9F => self.apu.wave_ram_write(off - 0x90, v, &self.io),
            0xA0..=0xA3 => self.apu.fifo_write(0, v),
            0xA4..=0xA7 => self.apu.fifo_write(1, v),
            0xB0..=0xDF => {
                self.io[off] = v;
                if (off - 0xB0) % 12 == 11 {
                    self.dma_control_written((off - 0xB0) / 12);
                }
            }
            0x100..=0x10F => {
                self.io[off] = v;
                if off % 4 == 2 {
                    self.timer_control_written((off - 0x100) / 4);
                }
            }
            0x132 | 0x133 => {
                self.io[off] = v;
                self.update_keypad_irq();
            }
            // SIOMULTI0–3 in Multi-Player mode only accept data from the link.
            0x120..=0x127 if (self.io[0x129] >> 4) & 3 == 2 => {}
            0x128 => {
                // The player number and the error flag (bits 4–6) are read-only.
                self.io[off] = (v & !0x70) | (self.io[off] & 0x70);
                self.sio_control_written();
            }
            0x129 => {
                self.io[off] = v;
                self.sio_control_written();
            }
            0x200 | 0x201 => {
                let sh = (off & 1) * 8;
                self.ie = (self.ie & !(0xFF << sh)) | (v as u16) << sh;
                self.irq_inputs_changed(self.now + self.cycles as u64);
            }
            0x202 | 0x203 => {
                self.if_ &= !((v as u16) << ((off & 1) * 8));
                self.irq_inputs_changed(self.now + self.cycles as u64);
            }
            0x204 => self.waitcnt = (self.waitcnt & 0xFF00) | v as u16,
            0x205 => {
                self.waitcnt = (self.waitcnt & 0x00FF) | ((v as u16 & 0x7F) << 8);
                if self.waitcnt & 0x4000 == 0 {
                    self.pf_active = false; // disabling prefetch empties the buffer
                }
            }
            0x208 => {
                self.ime = v & 1 != 0;
                self.irq_inputs_changed(self.now + self.cycles as u64);
            }
            // POSTFLG: the BIOS sets bit 0 after booting; writing zeros does not clear it (nba hw-test: haltcnt).
            0x300 => self.io[0x300] |= v & 1,
            // HALTCNT: sleeping works only from BIOS code (including our HLE); a direct write
            // from a game does nothing (nba hw-test: haltcnt). Halt and Stop are treated the same.
            0x301 => {
                if self.pc_in_bios {
                    self.halted = true;
                }
            }
            _ => self.io[off] = v,
        }
    }

    // ---- memory map -----------------------------------------------------------------------

    /// Cost of the first (non-sequential) and the next (sequential) 16-bit access to ROM
    /// in the area of `addr`, including 1 base cycle. Wait states from WAITCNT (GBATEK: GBA System Control).
    fn rom_timing(&self, addr: u32) -> (u32, u32) {
        let ws = (((addr >> 24) as usize).clamp(8, 0xD) - 8) >> 1;
        let nonseq = [4, 3, 2, 8][((self.waitcnt >> (2 + 3 * ws)) & 3) as usize];
        let seq = match ws {
            0 => {
                if self.waitcnt & 0x10 != 0 {
                    1
                } else {
                    2
                }
            }
            1 => {
                if self.waitcnt & 0x80 != 0 {
                    1
                } else {
                    4
                }
            }
            _ => {
                if self.waitcnt & 0x400 != 0 {
                    1
                } else {
                    8
                }
            }
        };
        (1 + nonseq, 1 + seq)
    }

    /// An access is sequential when the address continues the previous one. The cartridge has a 17-bit address
    /// counter, so ROM → ROM across a 128 KiB boundary is always non-sequential; entering ROM
    /// from another area (e.g. LDM from 0x07FFFFF8 through 0x08000000) is not, as the counter has not started yet
    /// (nba hw-test: bus/128kb-boundary).
    fn is_sequential(&mut self, addr: u32) -> bool {
        if let Some(forced) = self.seq_override.take() {
            return forced;
        }
        // A sequential ROM access requires the previous access to have gone to the cartridge too (its address
        // counter is then active) and not to cross a 128 KiB boundary.
        let rom = (8..=0xD).contains(&(addr >> 24));
        addr == self.next_seq && !(rom && (!self.last_was_rom || addr & 0x1_FFFF == 0))
    }

    fn access_cost(&mut self, addr: u32, size: u32) -> u32 {
        let mut seq = self.is_sequential(addr);
        let rom_access = (8..=0xD).contains(&(addr >> 24));
        if rom_access && self.code_fetch && self.rom_data_last {
            seq = false;
        }
        self.rom_data_last = rom_access && !self.code_fetch;
        self.next_seq = addr.wrapping_add(size);
        self.last_was_rom = (8..=0xD).contains(&(addr >> 24));
        let wide = size == 4;
        let region = addr >> 24;
        let cost = match region {
            2 => {
                if wide {
                    6
                } else {
                    3
                }
            }
            // Palette and VRAM have a 16-bit bus (a word = 2 cycles), OAM a 32-bit one (always 1 cycle).
            5 | 6 => {
                if wide {
                    2
                } else {
                    1
                }
            }
            7 => 1,
            8..=0xD => {
                // A data access to ROM breaks the prefetch stream (code fetched from the buffer
                // takes another path: `fetch_cost`).
                let penalty = self.stop_prefetch();
                let (nonseq, seq_cost) = self.rom_timing(addr);
                let first = if seq { seq_cost } else { nonseq };
                return penalty + if wide { first + seq_cost } else { first };
            }
            0xE | 0xF => self.stop_prefetch() + 1 + [4, 3, 2, 8][(self.waitcnt & 3) as usize],
            _ => 1,
        };
        self.prefetch_advance(cost);
        cost
    }

    /// Duration of a sequential fetch of one opcode by the prefetcher.
    fn prefetch_duty(&self) -> u32 {
        self.rom_timing(self.pf_head).1 * (self.pf_width / 2)
    }

    /// The prefetcher fetches consecutive opcodes when the bus is free (the CPU executes
    /// instructions from RAM or computes internally); each takes as long as a sequential access.
    #[inline]
    fn prefetch_advance(&mut self, cycles: u32) {
        if !self.pf_active || self.pf_full() {
            return;
        }
        if cycles < self.pf_left {
            self.pf_left -= cycles;
            return;
        }
        self.pf_len += 1;
        let over = cycles - self.pf_left;
        let duty = self.prefetch_duty();
        let room = PREFETCH_CAPACITY / self.pf_width - self.pf_len;
        let more = if over < duty { 0 } else { over / duty };
        self.pf_len += more.min(room);
        // Once the buffer is full, the next fetch waits at its beginning.
        self.pf_left = if more < room {
            duty - (over - more * duty)
        } else {
            duty
        };
    }

    /// Takes the cartridge bus away from the prefetcher. If it is just finishing a halfword while the CPU runs
    /// code from ROM, the access has to wait one more cycle. This behaviour and the three cases in
    /// `fetch_cost` follow [NanoBoyAdvance](https://github.com/nba-emu/NanoBoyAdvance) (GPL-3.0-or-later).
    fn stop_prefetch(&mut self) -> u32 {
        if !std::mem::take(&mut self.pf_active) || !self.pc_in_rom || self.pf_full() {
            return 0;
        }
        let half = self.prefetch_duty() / 2 + 1;
        u32::from(self.pf_left == 1 || (self.pf_width == 4 && self.pf_left == half))
    }

    fn pf_full(&self) -> bool {
        self.pf_len * self.pf_width >= PREFETCH_CAPACITY
    }

    /// Cost of fetching an opcode from ROM with the prefetch buffer enabled (WAITCNT bit 14): a cycle if it is in
    /// the buffer, the rest of its fetch if that is under way, and otherwise an ordinary access that starts
    /// the stream anew.
    fn fetch_cost(&mut self, addr: u32, size: u32) -> u32 {
        let cost = if self.pf_active && size == self.pf_width && addr == self.pf_head {
            let cost = if self.pf_len > 0 { 1 } else { self.pf_left };
            self.prefetch_advance(cost);
            self.pf_len -= 1;
            self.pf_head += size;
            cost
        } else {
            let penalty = self.stop_prefetch();
            let (nonseq, seq_cost) = self.rom_timing(addr);
            // A code fetch after a data access in another area is still sequential if the address is continuous.
            let seq = addr == self.next_seq && !(addr & 0x1_FFFF == 0 && self.last_was_rom);
            let first = if seq { seq_cost } else { nonseq };
            self.pf_active = true;
            self.pf_head = addr.wrapping_add(size);
            self.pf_width = size;
            self.pf_len = 0;
            self.pf_left = self.prefetch_duty();
            penalty + if size == 4 { first + seq_cost } else { first }
        };
        self.next_seq = addr.wrapping_add(size);
        self.last_was_rom = true;
        cost
    }

    /// Converts a VRAM address to an array index. 0x06018000–0x0601FFFF mirrors OBJ VRAM
    /// (0x06010000–0x06017FFF); in the bitmap modes (3–5) the lower half of that mirror
    /// (0x06018000–0x0601BFFF) is a "hole": reads give 0, writes are ignored
    /// (nba hw-test: ppu/vram-mirror).
    fn vram_index(&self, addr: u32) -> Option<usize> {
        let a = addr as usize & 0x1_FFFF;
        if a < 0x1_8000 {
            Some(a)
        } else if self.io[0] & 7 >= 3 && a < 0x1_C000 {
            None
        } else {
            Some(a - 0x8000)
        }
    }

    fn eeprom_region(&self, addr: u32) -> bool {
        addr >> 24 == 0xD && self.cart.has_eeprom()
    }

    fn read16_raw(&mut self, addr: u32) -> u16 {
        let a = addr & !1;
        match a >> 24 {
            0 => {
                let i = (a & 0x3FFF) as usize;
                if a >= 0x4000 {
                    self.open_bus16(a)
                } else if self.pc_in_bios {
                    u16::from_le_bytes([self.bios[i], self.bios[i + 1]])
                } else {
                    // Read protection: from outside the BIOS only the last fetched opcode is visible.
                    (self.bios_latch >> ((a & 2) * 8)) as u16
                }
            }
            2 => {
                let i = (a & 0x3_FFFF) as usize;
                u16::from_le_bytes([self.ewram[i], self.ewram[i + 1]])
            }
            3 => {
                let i = (a & 0x7FFF) as usize;
                u16::from_le_bytes([self.iwram[i], self.iwram[i + 1]])
            }
            4 => {
                if a & 0x00FF_FFFF < IO_SIZE as u32 {
                    self.io_read16((a & 0x3FF) as usize)
                } else {
                    self.open_bus16(a)
                }
            }
            5 => {
                let i = (a & 0x3FF) as usize;
                u16::from_le_bytes([self.palette[i], self.palette[i + 1]])
            }
            6 => match self.vram_index(a) {
                Some(i) => u16::from_le_bytes([self.vram[i], self.vram[i + 1]]),
                None => 0,
            },
            7 => {
                let i = (a & 0x3FF) as usize;
                u16::from_le_bytes([self.oam[i], self.oam[i + 1]])
            }
            // Fast path: ordinary ROM outside the GPIO window (0x080000C4–C9) and outside EEPROM (0x0D…).
            8..=0xC if (a & 0x01FF_FFFF).wrapping_sub(0xC0) >= 0x10 => {
                self.cart.rom_read16(a & 0x01FF_FFFF)
            }
            8..=0xD if a >> 24 == 0xD && self.cart.has_eeprom() => self.cart.eeprom_read(),
            8..=0xD => {
                let off = a & 0x01FF_FFFF;
                self.cart
                    .gpio_read(off)
                    .unwrap_or_else(|| self.cart.rom_read16(off))
            }
            // SRAM has an 8-bit bus and sees the full address, odd ones too.
            0xE | 0xF => {
                let b = self.cart.backup_read8(addr) as u16;
                b | b << 8
            }
            _ => self.open_bus16(a),
        }
    }

    /// A read from an unused address returns what is left on the bus: the last fetched opcode.
    fn open_bus16(&self, addr: u32) -> u16 {
        (self.open_bus >> ((addr & 2) * 8)) as u16
    }

    fn read8_raw(&mut self, addr: u32) -> u8 {
        match addr >> 24 {
            0xE | 0xF => self.cart.backup_read8(addr),
            4 => {
                if addr & 0x00FF_FFFF < IO_SIZE as u32 {
                    self.io_read8((addr & 0x3FF) as usize)
                } else {
                    (self.open_bus16(addr) >> ((addr & 1) * 8)) as u8
                }
            }
            _ => (self.read16_raw(addr) >> ((addr & 1) * 8)) as u8,
        }
    }

    fn read32_raw(&mut self, addr: u32) -> u32 {
        let a = addr & !3;
        match a >> 24 {
            2 => {
                let i = (a & 0x3_FFFF) as usize;
                u32::from_le_bytes(self.ewram[i..i + 4].try_into().unwrap())
            }
            3 => {
                let i = (a & 0x7FFF) as usize;
                u32::from_le_bytes(self.iwram[i..i + 4].try_into().unwrap())
            }
            0xE | 0xF => self.cart.backup_read8(addr) as u32 * 0x0101_0101,
            8..=0xC if (a & 0x01FF_FFFF).wrapping_sub(0xC0) >= 0x10 => {
                self.cart.rom_read32(a & 0x01FF_FFFF)
            }
            _ => {
                let lo = self.read16_raw(a) as u32;
                let hi = self.read16_raw(a + 2) as u32;
                lo | hi << 16
            }
        }
    }

    fn write8_raw(&mut self, addr: u32, v: u8) {
        match addr >> 24 {
            2 => self.ewram[(addr & 0x3_FFFF) as usize] = v,
            3 => self.iwram[(addr & 0x7FFF) as usize] = v,
            4 => {
                if addr & 0x00FF_FFFF < IO_SIZE as u32 {
                    self.io_write8((addr & 0x3FF) as usize, v);
                }
            }
            // 8-bit writes to the palette and background VRAM duplicate the byte over the whole halfword; OAM ignores them.
            5 => {
                self.ppu_catch_up();
                let i = (addr & 0x3FE) as usize;
                self.palette[i] = v;
                self.palette[i + 1] = v;
            }
            6 => {
                self.ppu_catch_up();
                let limit = if self.io[0] & 7 >= 3 {
                    0x1_4000
                } else {
                    0x1_0000
                };
                if let Some(i) = self.vram_index(addr).filter(|&i| i < limit) {
                    let i = i & !1;
                    self.vram[i] = v;
                    self.vram[i + 1] = v;
                }
            }
            8..=0xD => self.cart.gpio_write(addr & 0x01FF_FFFF, v as u16),
            0xE | 0xF => self.cart.backup_write8(addr, v),
            _ => {}
        }
    }

    fn write16_raw(&mut self, addr: u32, v: u16) {
        let a = addr & !1;
        let bytes = v.to_le_bytes();
        match a >> 24 {
            2 => {
                let i = (a & 0x3_FFFF) as usize;
                self.ewram[i..i + 2].copy_from_slice(&bytes);
            }
            3 => {
                let i = (a & 0x7FFF) as usize;
                self.iwram[i..i + 2].copy_from_slice(&bytes);
            }
            4 => {
                if a & 0x00FF_FFFF < IO_SIZE as u32 {
                    let off = (a & 0x3FF) as usize;
                    if off == 0x128 {
                        // SIOCNT: a halfword write is indivisible; the mode (high byte) must be
                        // known before the low byte with the Start bit starts a transfer.
                        self.io_write8(off + 1, bytes[1]);
                        self.io_write8(off, bytes[0]);
                    } else {
                        self.io_write8(off, bytes[0]);
                        self.io_write8(off + 1, bytes[1]);
                    }
                }
            }
            5 => {
                self.ppu_catch_up();
                let i = (a & 0x3FF) as usize;
                self.palette[i..i + 2].copy_from_slice(&bytes);
            }
            6 => {
                self.ppu_catch_up();
                if let Some(i) = self.vram_index(a) {
                    self.vram[i..i + 2].copy_from_slice(&bytes);
                }
            }
            7 => {
                self.ppu_catch_up();
                let i = (a & 0x3FF) as usize;
                self.oam[i..i + 2].copy_from_slice(&bytes);
            }
            0xD if self.eeprom_region(a) => self.cart.eeprom_write(v),
            8..=0xD => self.cart.gpio_write(a & 0x01FF_FFFF, v),
            0xE | 0xF => self.cart.backup_write8(addr, (v >> ((addr & 1) * 8)) as u8),
            _ => {}
        }
    }

    fn write32_raw(&mut self, addr: u32, v: u32) {
        let a = addr & !3;
        match a >> 24 {
            2 => {
                let i = (a & 0x3_FFFF) as usize;
                self.ewram[i..i + 4].copy_from_slice(&v.to_le_bytes());
            }
            3 => {
                let i = (a & 0x7FFF) as usize;
                self.iwram[i..i + 4].copy_from_slice(&v.to_le_bytes());
            }
            0xE | 0xF => self.cart.backup_write8(addr, (v >> ((addr & 3) * 8)) as u8),
            _ => {
                self.write16_raw(a, v as u16);
                self.write16_raw(a + 2, (v >> 16) as u16);
            }
        }
    }
}

impl Bus for SysBus {
    fn read8(&mut self, addr: u32) -> u8 {
        self.poll_dma();
        self.sync_before_io(addr);
        self.cycles += self.access_cost(addr, 1);
        self.read8_raw(addr)
    }

    fn read16(&mut self, addr: u32) -> u16 {
        self.sync_before_open_bus(addr);
        self.poll_dma();
        self.sync_before_io(addr);
        self.cycles += self.access_cost(addr, 2);
        self.read16_raw(addr)
    }

    fn read32(&mut self, addr: u32) -> u32 {
        self.sync_before_open_bus(addr);
        self.poll_dma();
        self.sync_before_io(addr);
        self.cycles += self.access_cost(addr, 4);
        self.read32_raw(addr)
    }

    fn write8(&mut self, addr: u32, value: u8) {
        self.poll_dma();
        self.cycles += self.access_cost(addr, 1);
        self.sync_before_io(addr);
        self.sync_before_video_write(addr);
        self.write8_raw(addr, value);
    }

    fn write16(&mut self, addr: u32, value: u16) {
        self.poll_dma();
        self.cycles += self.access_cost(addr, 2);
        self.sync_before_io(addr);
        self.sync_before_video_write(addr);
        self.write16_raw(addr, value);
    }

    fn write32(&mut self, addr: u32, value: u32) {
        self.poll_dma();
        self.cycles += self.access_cost(addr, 4);
        self.sync_before_io(addr);
        self.sync_before_video_write(addr);
        self.write32_raw(addr, value);
    }

    fn fetch16(&mut self, addr: u32) -> u16 {
        self.poll_dma();
        self.pc_in_bios = addr < 0x4000;
        let from_rom = (8..=0xD).contains(&(addr >> 24));
        let v = if self.waitcnt & 0x4000 != 0 && from_rom {
            self.cycles += self.fetch_cost(addr, 2);
            self.read16_raw(addr)
        } else {
            self.code_fetch = true;
            let v = self.read16(addr);
            self.code_fetch = false;
            v
        };
        self.pc_in_rom = from_rom;
        self.open_bus = v as u32 | (v as u32) << 16;
        if self.pc_in_bios {
            self.bios_latch = self.open_bus;
        }
        v
    }

    fn fetch32(&mut self, addr: u32) -> u32 {
        self.poll_dma();
        self.pc_in_bios = addr < 0x4000;
        let from_rom = (8..=0xD).contains(&(addr >> 24));
        let v = if self.waitcnt & 0x4000 != 0 && from_rom {
            self.cycles += self.fetch_cost(addr, 4);
            self.read32_raw(addr)
        } else {
            self.code_fetch = true;
            let v = self.read32(addr);
            self.code_fetch = false;
            v
        };
        self.pc_in_rom = from_rom;
        self.open_bus = v;
        if self.pc_in_bios {
            self.bios_latch = v;
        }
        v
    }

    fn set_bios_latch(&mut self, value: u32) {
        // Called at the beginning of every HLE function: from now on "BIOS code" acts on our behalf.
        self.bios_latch = value;
        self.pc_in_bios = true;
    }

    fn bios_exit_cost(&mut self, cycles: u32) {
        if self.halted {
            self.wake_cost += cycles;
        } else {
            self.idle(cycles);
        }
    }

    fn idle(&mut self, cycles: u32) {
        // In internal cycles the CPU does not need the bus: a waiting DMA can take it over during
        // them, and the rest of those cycles passes in parallel with the transfer.
        if self.dma_armed != 0 && !self.in_dma {
            let now = self.now + self.cycles as u64;
            if now + u64::from(cycles) > self.dma_due {
                let before = self.dma_due.saturating_sub(now) as u32;
                self.cycles += before;
                self.prefetch_advance(before);
                self.flush_dma();
                return;
            }
        }
        self.cycles += cycles;
        self.prefetch_advance(cycles);
        // "Prefetch Disable Bug" (GBATEK): without the prefetch buffer, an opcode fetch from ROM after an internal
        // cycle (MUL, shift by register, LDR…) is non-sequential.
        if self.waitcnt & 0x4000 == 0 {
            self.next_seq = u32::MAX;
        }
    }

    fn irq_pending(&self) -> bool {
        let now = self.now + self.cycles as u64;
        self.ime && self.ie & self.if_ != 0 && now >= self.irq_since + u64::from(IRQ_DELAY)
    }
}

impl Snapshot for SysBus {
    /// BIOS and ROM are not stored (constant). The frontend sets the buttons every frame.
    fn save(&self, w: &mut StateWriter) {
        w.bytes(&self.ewram);
        w.bytes(&self.iwram);
        w.bytes(&self.io);
        w.bytes(&self.palette);
        w.bytes(&self.vram);
        w.bytes(&self.oam);
        w.u16(self.ie);
        w.u16(self.if_);
        w.bool(self.ime);
        w.u16(self.waitcnt);
        w.bool(self.halted);
        for t in &self.timers {
            w.u16(t.counter);
            w.u32(t.acc);
            w.bool(t.enabled);
            w.u32(t.delay);
        }
        for d in &self.dma {
            w.u32(d.src);
            w.u32(d.dst);
            w.u32(d.count);
            w.bool(d.active);
            w.u32(d.latch);
        }
        w.u32(self.cycles);
        w.u32(self.next_seq);
        w.u32(self.bios_latch);
        w.bool(self.pc_in_bios);
        w.u32(self.open_bus);
        w.bool(self.last_was_rom);
        w.u32(self.rom_latch);
        // Two former DMA fields, which stay in the format so that old states can still be loaded; the first now
        // holds the cycle counter.
        // There is no waiting DMA here: `run_frame` finishes it before the state is saved.
        w.u32(self.now as u32);
        w.bool(false);
        w.bool(self.key_irq);
        w.u32(self.sio_countdown);
        w.u32(self.wake_cost);
        // The moment may lie a cycle ahead (see `raise_irq_at`), so the age is stored one larger.
        let age = (self.now + 1).saturating_sub(self.irq_since).min(0xFFFF) as u32;
        w.u32(if self.irq_raw { age } else { 0 });
        w.bool(self.irq_raw);
        w.bool(self.pf_active);
        let stream = [self.pf_head, self.pf_len | self.pf_width << 8, self.pf_left];
        for v in if self.pf_active { stream } else { [0; 3] } {
            w.u32(v);
        }
        self.ppu.save(w);
        self.apu.save(w);
        self.cart.save(w);
    }

    fn load(&mut self, r: &mut StateReader) {
        r.bytes_into(&mut self.ewram);
        r.bytes_into(&mut self.iwram);
        r.bytes_into(&mut self.io);
        r.bytes_into(&mut self.palette);
        r.bytes_into(&mut self.vram);
        r.bytes_into(&mut self.oam);
        self.ie = r.u16();
        self.if_ = r.u16();
        self.ime = r.bool();
        self.waitcnt = r.u16();
        self.halted = r.bool();
        for t in &mut self.timers {
            t.counter = r.u16();
            t.acc = r.u32();
            t.enabled = r.bool();
            t.delay = r.u32().min(1);
        }
        for d in &mut self.dma {
            d.src = r.u32();
            d.dst = r.u32();
            d.count = r.u32();
            d.active = r.bool();
            d.latch = r.u32();
        }
        self.cycles = r.u32();
        self.deadline = 0;
        self.next_seq = r.u32();
        self.bios_latch = r.u32();
        self.pc_in_bios = r.bool();
        self.open_bus = r.u32();
        self.last_was_rom = r.bool();
        self.rom_latch = r.u32();
        // The prescalers of the timers depend on the cycle counter. Its upper part only has to leave room for
        // moments that lie before the saved one.
        self.now = (1 << 32) | u64::from(r.u32());
        let _ = r.bool(); // former DMA field
        self.dma_armed = 0;
        self.key_irq = r.bool();
        self.sio_countdown = r.u32();
        self.wake_cost = r.u32();
        self.irq_since = self.now + 1 - u64::from(r.u32().min(0xFFFF));
        self.irq_raw = r.bool();
        self.pf_active = r.bool();
        self.pf_head = r.u32();
        let (len, left) = (r.u32(), r.u32());
        self.pf_width = len >> 8;
        // States saved before the size of an opcode was known start with an empty buffer.
        self.pf_active &= matches!(self.pf_width, 2 | 4);
        if !self.pf_active {
            self.pf_width = 2;
        }
        self.pf_len = (len & 0xFF).min(PREFETCH_CAPACITY / self.pf_width);
        self.pf_left = left.min(32);
        self.dma_busy_until = [0; 4]; // time may have gone back (rewinding)
        self.ppu.load(r);
        self.apu.load(r);
        self.cart.load(r);
        self.frame_ready = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bus() -> SysBus {
        SysBus::new(vec![0x11, 0x22, 0x33, 0x44], vec![])
    }

    #[test]
    fn ewram_and_iwram_mirror() {
        let mut b = bus();
        b.write32(0x0200_0010, 0xDEAD_BEEF);
        assert_eq!(b.read32(0x0204_0010), 0xDEAD_BEEF);
        b.write8(0x0300_0001, 0x7F);
        assert_eq!(b.read8(0x0300_8001), 0x7F);
    }

    #[test]
    fn rom_is_mirrored_across_wait_state_regions() {
        let mut b = bus();
        assert_eq!(b.read32(0x0800_0000), 0x4433_2211);
        assert_eq!(b.read32(0x0A00_0000), 0x4433_2211);
        assert_eq!(b.read32(0x0C00_0000), 0x4433_2211);
    }

    #[test]
    fn palette_byte_write_duplicates_and_oam_ignores() {
        let mut b = bus();
        b.write8(0x0500_0001, 0xAB);
        assert_eq!(b.read16(0x0500_0000), 0xABAB);
        b.write8(0x0700_0000, 0x55);
        assert_eq!(b.read16(0x0700_0000), 0);
    }

    #[test]
    fn vram_mirrors_upper_32k() {
        let mut b = bus();
        b.write16(0x0601_0000, 0x1234);
        assert_eq!(b.read16(0x0601_8000), 0x1234);
    }

    #[test]
    fn if_register_is_write_one_to_clear() {
        let mut b = bus();
        b.raise_irq(IRQ_VBLANK | IRQ_HBLANK);
        b.write16(0x0400_0202, IRQ_VBLANK);
        assert_eq!(b.read16(0x0400_0202), IRQ_HBLANK);
        b.write8(0x0400_0202, 0x02);
        assert_eq!(b.read16(0x0400_0202), 0);
    }

    #[test]
    fn irq_pending_requires_ime_ie_and_if() {
        let mut b = bus();
        b.raise_irq(IRQ_VBLANK);
        b.write16(0x0400_0200, IRQ_VBLANK);
        assert!(!b.irq_pending());
        // STR that enables IME: the CPU sees the interrupt 3 cycles after the write.
        b.write16(0x0400_0208, 1);
        for cycle in 0..3 {
            assert!(!b.irq_pending(), "too early (cycle {cycle})");
            b.idle(1);
        }
        assert!(b.irq_pending());
    }

    #[test]
    fn hardware_interrupts_count_from_the_moment_they_are_raised() {
        // A timer that overflows after 10 cycles, in the middle of a long instruction.
        let mut b = bus();
        b.write16(0x0400_0200, IRQ_TIMER0);
        b.write16(0x0400_0208, 1);
        b.sync();
        b.write32(0x0400_0100, 0x00C0_FFF6);
        let start = b.now + b.cycles as u64 + 1; // the first tick comes a cycle after the write
        b.idle(12);
        b.sync();
        assert!(b.if_ & IRQ_TIMER0 != 0 && !b.irq_pending());
        while !b.irq_pending() {
            b.idle(1);
            assert!(b.cycles < 10);
        }
        assert_eq!(
            b.now + b.cycles as u64 - start,
            10 + 1 + u64::from(IRQ_DELAY)
        );
    }

    #[test]
    fn keyinput_is_active_low() {
        let mut b = bus();
        assert_eq!(b.read16(0x0400_0130), 0x3FF);
        b.set_keys(0x001);
        assert_eq!(b.read16(0x0400_0130), 0x3FE);
    }

    #[test]
    fn vblank_flag_and_irq_after_160_lines() {
        let mut b = bus();
        b.write16(0x0400_0004, 0x0008); // VBlank IRQ enable
        b.advance(CYCLES_LINE * 160);
        assert!(b.frame_ready);
        assert_eq!(b.if_ & IRQ_VBLANK, IRQ_VBLANK);
        assert_eq!(b.read16(0x0400_0004) & 1, 1);
        assert_eq!(b.read16(0x0400_0006), 160);
    }

    #[test]
    fn timer_overflow_raises_irq_and_reloads() {
        let mut b = bus();
        b.write16(0x0400_0100, 0xFFF0); // reload
        b.write16(0x0400_0102, 0x00C0); // enable + IRQ, prescaler 1
        b.advance(0x18); // first tick only after 1 cycle of start delay
        assert_eq!(b.if_ & (IRQ_TIMER0), IRQ_TIMER0);
        assert_eq!(b.read16(0x0400_0100), 0xFFF7); // overflow after 0x10 ticks, then 7 from the reload
    }

    #[test]
    fn timer_cascade_counts_previous_overflows() {
        let mut b = bus();
        b.write16(0x0400_0100, 0xFFFF);
        b.write16(0x0400_0102, 0x0080);
        b.write16(0x0400_0104, 0x0000);
        b.write16(0x0400_0106, 0x0084); // cascade
        b.advance(3);
        assert_eq!(b.read16(0x0400_0104), 3);
    }

    #[test]
    fn immediate_dma_copies_halfwords() {
        let mut b = bus();
        b.write16(0x0200_0000, 0x1111);
        b.write16(0x0200_0002, 0x2222);
        b.write32(0x0400_00D4, 0x0200_0000); // DMA3SAD
        b.write32(0x0400_00D8, 0x0200_0100); // DMA3DAD
        b.write32(0x0400_00DC, 0x8000_0002);
        b.idle(2); // 2 units, enable, immediate
        assert_eq!(b.read16(0x0200_0100), 0x1111);
        assert_eq!(b.read16(0x0200_0102), 0x2222);
        assert_eq!(
            b.read16(0x0400_00DE) & 0x8000,
            0,
            "DMA turns off after the transfer"
        );
    }

    #[test]
    fn hblank_dma_runs_each_visible_line_when_repeating() {
        let mut b = bus();
        b.write32(0x0200_0000, 0xAABB_CCDD);
        b.write32(0x0400_00D4, 0x0200_0000);
        b.write32(0x0400_00D8, 0x0200_0200);
        b.write16(0x0400_00DC, 1); // one unit
        // enable | repeat | 32-bit | timing = HBlank (2 << 12)
        b.write16(0x0400_00DE, 0x8000 | 0x0200 | 0x0400 | (2 << 12));
        b.advance(CYCLES_VISIBLE);
        assert_eq!(b.read32(0x0200_0200), 0xAABB_CCDD);
    }

    #[test]
    fn sram_byte_access_and_replication() {
        let mut b = SysBus::new(b"SRAM_V113".to_vec(), vec![]);
        b.write8(0x0E00_0000, 0x5A);
        assert_eq!(b.read8(0x0E00_0000), 0x5A);
        assert_eq!(b.read16(0x0E00_0000), 0x5A5A);
        assert_eq!(b.read32(0x0E00_0000), 0x5A5A_5A5A);
    }

    #[test]
    fn code_fetch_after_rom_data_access_is_nonsequential() {
        // LDR from a literal in ROM: the address of the next opcode is continuous, but after a data access
        // the code fetch is non-sequential (nba: pipe.access = Nonsequential; hw-test haltcnt TIME ROM).
        let mut b = bus();
        b.fetch32(0x0800_0000);
        b.read32(0x0800_0100); // data
        b.cycles = 0;
        b.fetch32(0x0800_0104); // continues the data address
        assert_eq!(b.cycles, 8); // N + S instead of S + S
        b.cycles = 0;
        b.fetch32(0x0800_0108); // sequential from here on
        assert_eq!(b.cycles, 6);
    }

    #[test]
    fn rom_wait_states_depend_on_waitcnt_and_sequentiality() {
        let mut b = bus();
        b.cycles = 0;
        b.read16(0x0800_0000); // nonseq: 1 + 4
        assert_eq!(b.cycles, 5);
        b.cycles = 0;
        b.read16(0x0800_0002); // seq: 1 + 2
        assert_eq!(b.cycles, 3);
        b.write16(0x0400_0204, 0x0010); // WS0 seq = 1
        b.read16(0x0800_0002); // the IO access broke the sequence
        b.cycles = 0;
        b.read16(0x0800_0004);
        assert_eq!(b.cycles, 2);
    }

    #[test]
    fn keypad_irq_fires_on_rising_edge_only() {
        let mut b = bus();
        b.write16(0x0400_0132, 0x4000 | 0x0001); // interrupt on A
        b.set_keys(1);
        assert_ne!(b.if_ & IRQ_KEYPAD, 0);
        b.if_ = 0;
        b.set_keys(1); // button still held: no new interrupt
        assert_eq!(b.if_ & IRQ_KEYPAD, 0);
        b.set_keys(0);
        b.set_keys(1);
        assert_ne!(b.if_ & IRQ_KEYPAD, 0);
    }

    #[test]
    fn keypad_irq_and_mode_needs_all_buttons() {
        let mut b = bus();
        b.write16(0x0400_0132, 0xC000 | 0x0003);
        b.set_keys(1);
        assert_eq!(b.if_ & IRQ_KEYPAD, 0);
        b.set_keys(3);
        assert_ne!(b.if_ & IRQ_KEYPAD, 0);
    }

    #[test]
    fn serial_transfer_without_partner_completes_with_ones_and_irq() {
        let mut b = bus();
        // Normal 8 bit, internal clock 2 MHz, IRQ, Start.
        b.write16(0x0400_0128, 0x4000 | 0x0080 | 0x0003);
        assert_ne!(b.read16(0x0400_0128) & 0x80, 0);
        b.advance(8 * 8);
        assert_eq!(b.read16(0x0400_0128) & 0x80, 0, "Start should be cleared");
        assert_eq!(b.read8(0x0400_012A), 0xFF);
        assert_ne!(b.if_ & IRQ_SERIAL, 0);
    }

    #[test]
    fn serial_control_halfword_write_uses_the_new_mode() {
        let mut b = bus();
        // First Normal 8 bit mode, then Normal 32 bit + Start in one write: the mode must be the new one.
        b.write16(0x0400_0128, 0);
        b.write16(0x0400_0128, 0x1000 | 0x0080 | 0x0003);
        b.advance(32 * 8);
        assert_eq!(b.read32(0x0400_0120), u32::MAX);
        assert_eq!(b.read16(0x0400_0128) & 0x80, 0);
    }

    #[test]
    fn serial_multiplayer_reports_own_data_and_silent_slaves() {
        let mut b = bus();
        b.write16(0x0400_012A, 0x1234);
        b.write16(0x0400_0128, 0x2000 | 0x0080); // multi-player, 9600 bd
        b.advance(18 * 1748 + 512);
        assert_eq!(b.read16(0x0400_0120), 0x1234);
        assert_eq!(b.read16(0x0400_0122), 0xFFFF);
        assert_eq!(b.read16(0x0400_0128) & 0x80, 0);
    }

    #[test]
    fn unused_addresses_read_the_last_fetched_opcode() {
        let mut b = bus();
        b.write32(0x0300_0000, 0xE1A0_0000);
        b.fetch32(0x0300_0000);
        assert_eq!(b.read32(0x0100_0000), 0xE1A0_0000);
        b.fetch16(0x0300_0002);
        assert_eq!(b.read16(0x1000_0000) as u32, b.open_bus & 0xFFFF);
    }

    #[test]
    fn partially_readable_registers_hide_write_only_bits() {
        let mut b = bus();
        for (reg, visible) in [(0x008, 0xDFFF), (0x048, 0x3F3F), (0x064, 0x4000)] {
            b.write16(0x0400_0000 + reg, 0xFFFF);
            assert_eq!(b.read16(0x0400_0000 + reg), visible, "register {reg:#x}");
        }
        assert_eq!(b.read16(0x0400_00B8), 0, "the DMA counter reads as zero");
        assert_eq!(b.read16(0x0400_0066), 0, "upper half of SOUND1CNT_X");
    }

    #[test]
    fn serial_registers_depend_on_the_selected_mode() {
        let mut b = bus();
        b.write16(0x0400_0128, 0x2000); // Multi-Player
        b.write16(0x0400_0120, 0xFFFF);
        assert_eq!(b.read16(0x0400_0120), 0, "SIOMULTI0 is read-only");
        b.write16(0x0400_0128, 0x1000); // Normal 32
        b.write32(0x0400_0120, 0x1234_5678);
        assert_eq!(b.read32(0x0400_0120), 0x1234_5678);
        b.write16(0x0400_0128, 0x3000); // UART
        assert_eq!(b.read16(0x0400_0128), 0x3020, "receive buffer empty");
        b.write16(0x0400_0128, 0x0000); // Normal 8: SD and SO read as 0
        b.write16(0x0400_0134, 0x00FF);
        assert_eq!(b.read16(0x0400_0134), 0x00F5);
    }

    #[test]
    fn prefetch_buffer_makes_sequential_code_fetches_cheap() {
        let mut b = bus();
        b.write16(0x0400_0204, 0x4000); // prefetch enabled, WS0 default (4/2)
        b.cycles = 0;
        b.fetch16(0x0800_0000); // chybienie: 1 + 4
        assert_eq!(b.cycles, 5);
        b.idle(12); // the prefetcher fetches 4 halfwords (3 cycles each)
        b.cycles = 0;
        for i in 1..=4 {
            b.fetch16(0x0800_0000 + i * 2);
        }
        assert_eq!(b.cycles, 4, "buffer hits cost 1 cycle");
        // A long jump: the stream starts anew.
        b.cycles = 0;
        b.fetch16(0x0800_1000);
        assert_eq!(b.cycles, 5);
    }

    #[test]
    fn prefetch_buffer_holds_whole_arm_opcodes() {
        let mut b = bus();
        b.write16(0x0400_0204, 0x4000);
        b.fetch32(0x0800_0000);
        b.idle(15); // two opcodes of 6 cycles and half of the third
        b.cycles = 0;
        b.fetch32(0x0800_0004);
        b.fetch32(0x0800_0008);
        assert_eq!(b.cycles, 2, "a hit costs one cycle for the whole opcode");
        b.cycles = 0;
        b.fetch32(0x0800_000C);
        assert_eq!(b.cycles, 1, "the rest of a fetch under way");
    }

    #[test]
    fn data_access_waits_for_a_halfword_that_is_just_finishing() {
        for (elapsed, cost) in [(1, 5), (2, 6), (3, 5)] {
            let mut b = bus();
            b.write16(0x0400_0204, 0x4000);
            b.fetch16(0x0800_0000);
            b.idle(elapsed);
            b.cycles = 0;
            b.read16(0x0800_0100);
            assert_eq!(b.cycles, cost, "{elapsed} cycles into the fetch");
        }
    }

    #[test]
    fn prefetch_stalls_when_buffer_is_empty() {
        let mut b = bus();
        b.write16(0x0400_0204, 0x4000);
        b.fetch16(0x0800_0000);
        b.cycles = 0;
        b.fetch16(0x0800_0002); // nothing has been fetched yet: full sequential cost
        assert_eq!(b.cycles, 3);
    }

    #[test]
    fn rom_data_access_flushes_prefetch() {
        let mut b = bus();
        b.write16(0x0400_0204, 0x4000);
        b.fetch16(0x0800_0000);
        b.idle(20);
        b.read16(0x0800_0100);
        b.cycles = 0;
        b.fetch16(0x0800_0002);
        assert_eq!(
            b.cycles, 5,
            "after the stream is broken, the fetch is non-sequential"
        );
    }

    #[test]
    fn rom_boundary_128k_breaks_sequence_only_between_rom_accesses() {
        let mut b = bus();
        // ROM → ROM across a 128 KiB boundary: non-sequential (1 + 4 + 1 + 2 for a word).
        b.read32(0x0801_FFFC);
        b.cycles = 0;
        b.read32(0x0802_0000);
        assert_eq!(b.cycles, 8);
        // OAM → ROM at a continuous address: the cartridge counter was not active, so non-sequential.
        b.read32(0x0700_03FC);
        b.next_seq = 0x0800_0000;
        b.last_was_rom = false;
        b.cycles = 0;
        b.read32(0x0800_0000);
        assert_eq!(b.cycles, 8);
        // ROM → ROM at a continuous address (not on a 128 KiB boundary): sequential.
        b.cycles = 0;
        b.read32(0x0800_0004);
        assert_eq!(b.cycles, 6);
    }

    #[test]
    fn dma_reads_from_bios_return_the_channel_latch() {
        let mut b = bus();
        b.write32(0x0300_0000, 0xDEAD_C0DE);
        b.write32(0x0400_00D4, 0x0300_0000); // DMA3 src
        b.write32(0x0400_00D8, 0x0300_0100); // dst
        b.write32(0x0400_00DC, 0x8400_0001);
        b.idle(2); // 32-bit, 1 unit, enable
        assert_eq!(b.read32(0x0300_0100), 0xDEAD_C0DE);
        b.write32(0x0400_00D4, 0x0000_0000); // source in the BIOS
        b.write32(0x0400_00D8, 0x0300_0200);
        b.write32(0x0400_00DC, 0x8400_0001);
        b.idle(2);
        assert_eq!(
            b.read32(0x0300_0200),
            0xDEAD_C0DE,
            "the BIOS is unreadable for DMA: the latch comes back"
        );
    }

    #[test]
    fn timer_starts_counting_one_cycle_after_enable() {
        let mut b = bus();
        b.write16(0x0400_0100, 0);
        b.write16(0x0400_0102, 0x0080);
        b.advance(3);
        assert_eq!(b.read16(0x0400_0100), 2);
    }

    #[test]
    fn prescaled_timers_tick_on_a_shared_divider() {
        let mut b = bus();
        b.advance(63); // enabled a cycle before the /64 divider boundary
        b.write16(0x0400_0102, 0x0081);
        let enabled_at = b.now;
        b.advance(64 - (enabled_at % 64) as u32);
        assert_eq!(
            b.read16(0x0400_0100),
            1,
            "first tick on the boundary, not after 64"
        );
        b.advance(64);
        assert_eq!(b.read16(0x0400_0100), 2);
    }

    #[test]
    fn halt_request_from_game_code_is_ignored() {
        let mut b = bus();
        b.write8(0x0400_0301, 0);
        assert!(!b.halted);
        b.set_bios_latch(0); // BIOS code (HLE) acts on our behalf
        b.write8(0x0400_0301, 0);
        assert!(b.halted);
    }
}
