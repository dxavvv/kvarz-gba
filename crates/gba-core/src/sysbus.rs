//! Magistrala systemowa GBA: mapa pamięci, rejestry I/O, kontroler przerwań,
//! timery, DMA oraz taktowanie dostępów. Trzyma też PPU i APU, bo to one
//! ciągną od siebie rejestry I/O i generują przerwania.

use crate::apu::Apu;
use crate::bus::Bus;
use crate::cart::Cartridge;
use crate::ppu::{CYCLES_LINE, CYCLES_VISIBLE, HEIGHT, LINES_TOTAL, Ppu, WIDTH};
use crate::state::{Snapshot, StateReader, StateWriter};

// Bity IE/IF.
pub const IRQ_VBLANK: u16 = 1 << 0;
pub const IRQ_HBLANK: u16 = 1 << 1;
pub const IRQ_VCOUNT: u16 = 1 << 2;
pub const IRQ_TIMER0: u16 = 1 << 3;
pub const IRQ_SERIAL: u16 = 1 << 7;
pub const IRQ_DMA0: u16 = 1 << 8;
pub const IRQ_KEYPAD: u16 = 1 << 12;

const IO_SIZE: usize = 0x400;
const FIFO_A_ADDR: u32 = 0x0400_00A0;
/// Opóźnienie (cykle) między spełnieniem warunku IME && IE & IF a zauważeniem go przez CPU.
/// CPU decyduje o wejściu w przerwanie na podstawie stanu z poprzedniej granicy instrukcji,
/// więc do tej liczby dochodzi jeszcze czas trwania ostatniej instrukcji (zob. `irq_pending`).
const IRQ_DELAY: u32 = 3;
/// Dzielniki preskalera timerów (1, 64, 256, 1024) jako przesunięcia.
const PRESCALER_SHIFT: [u32; 4] = [0, 6, 8, 10];
/// Ile cykli po włączeniu DMA natychmiastowego szyna należy jeszcze do CPU.
const DMA_START_DELAY: u64 = 2;
/// Pojemność bufora prefetch kartridża: 8 półsłów (GBATEK: „Game Pak Prefetch").
const PREFETCH_CAPACITY: u32 = 8;

#[derive(Default, Clone, Copy)]
struct Timer {
    counter: u16,
    /// Cykle zebrane za mało na pełny tick preskalera.
    acc: u32,
    enabled: bool,
    /// Cykle opóźnienia startu: po włączeniu timer zaczyna liczyć dopiero po nich.
    delay: u32,
}

#[derive(Default, Clone, Copy)]
struct Dma {
    src: u32,
    dst: u32,
    count: u32,
    active: bool,
    /// Ostatnio przesłana wartość (32 bity; transfer 16-bitowy zapisuje ją zduplikowaną). Odczyt
    /// z niedostępnego źródła (BIOS) zwraca tę wartość zamiast danych (nba hw-test: dma/latch).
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
    /// Trwa pobieranie opcodu (a nie dostęp do danych).
    code_fetch: bool,
    /// Ostatni dostęp do ROM-u był dostępem do danych: kolejne pobranie kodu jest nieseryjne.
    rom_data_last: bool,
    /// Wciśnięte przyciski (1 = wciśnięty), bity 0..9 jak w KEYINPUT.
    keys: u16,
    pub halted: bool,
    timers: [Timer; 4],
    dma: [Dma; 4],

    /// Cykle zużyte od ostatniego `sync` (dostępy do pamięci + cykle wewnętrzne CPU).
    pub cycles: u32,
    next_seq: u32,
    /// Ostatni opcod pobrany z BIOS-u – tyle zwraca odczyt BIOS-u z kodu spoza BIOS-u.
    bios_latch: u32,
    /// Czy ostatnie pobranie opcodu było z BIOS-u (wtedy odczyty BIOS-u są dozwolone).
    pc_in_bios: bool,
    /// Ustawiane przy wejściu w VBlank – sygnał „klatka gotowa".
    pub frame_ready: bool,

    /// Jak długo (w cyklach) trwa już spełniony warunek przerwania i czy trwał przy ostatnim sprawdzeniu.
    irq_age: u32,
    irq_raw: bool,
    /// Koszt powrotu z funkcji BIOS-u, która uśpiła CPU – płatny po obudzeniu.
    pub wake_cost: u32,
    /// Próg zebranych cykli, po którym trzeba zsynchronizować peryferia (najbliższe zdarzenie PPU,
    /// timera lub SIO). 0 = przelicz od razu. Nie jest częścią stanu zapisu.
    deadline: u32,
    /// Licznik cykli i jego wartości na dwóch ostatnich granicach instrukcji.
    now: u64,
    last_boundary: u64,
    prev_boundary: u64,
    /// Czy ostatni dostęp do magistrali dotyczył ROM-u (patrz `is_sequential`).
    last_was_rom: bool,
    /// Wewnętrzny licznik adresu kartridża (adres ostatniego półsłowa przesłanego przez DMA).
    rom_latch: u32,
    /// Wymuszona seryjność najbliższego dostępu (DMA liczy ją sam).
    seq_override: Option<bool>,
    /// Kanały w trybie natychmiastowym, które czekają na przejęcie szyny (maska bitów).
    pub dma_armed: u8,
    /// Chwila (w cyklach od startu), od której czekający DMA może przejąć szynę.
    dma_due: u64,
    /// Trwa transfer DMA; wyzwolenia innych kanałów w tym czasie czekają w kolejce.
    in_dma: bool,
    dma_pending: u8,
    dma_sound_pending: [bool; 2],
    /// Do kiedy trwa ostatni transfer kanału (w cyklach od startu). Liczymy go od razu w całości,
    /// więc to tu widać, że zdarzenie PPU wypadło jeszcze w jego trakcie.
    dma_busy_until: [u64; 4],
    /// Ustawiane, gdy jedno nadrabianie cykli trwa już dłużej niż klatkę: kanały wyzwalające się
    /// nawzajem dokładałyby pracy bez końca i `run_frame` nigdy by nie wrócił.
    dma_hold: bool,
    /// Ile cykli PPU ma jeszcze do nadrobienia względem `now`.
    ppu_lag: u64,
    /// Trwa obsługa zaległych wyzwoleń – kolejne nie mogą już ruszać z jej wnętrza.
    dma_draining: bool,
    /// Ostatnio pobrany opcod: tyle zwraca odczyt spod nieużywanego adresu (open bus).
    open_bus: u32,
    /// Czy warunek przerwania klawiatury jest spełniony (przerwanie wywołuje zbocze narastające).
    key_irq: bool,
    /// Cykle do końca trwającego transferu szeregowego (0 = brak transferu).
    sio_countdown: u32,
    /// Łącze z drugą konsolą jest włączone (zob. `link.rs`); nie jest częścią stanu zapisu.
    pub(crate) link_on: bool,
    /// Rola na kablu: `true` = „dziecko” (klient), `false` = „rodzic” (host). Czyta ją gra z SIOCNT.
    pub(crate) link_child: bool,
    /// Własny transfer (master) rozpoczęty i oczekujący na odpowiedź.
    pub(crate) link_waiting: bool,
    pub(crate) link_tx: Option<crate::link::LinkTransfer>,
    /// Bufor prefetch ROM: czy strumień jest aktywny, adres następnego półsłowa dla CPU,
    /// ile półsłów już pobrano i ile cykli zebrano na kolejne.
    pf_active: bool,
    pf_head: u32,
    pf_len: u32,
    pf_acc: u32,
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
            bios_latch: 0xE129_F000, // wartość po starcie systemu (0xDC+8)
            pc_in_bios: false,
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
            dma_draining: false,
            dma_busy_until: [0; 4],
            ppu_lag: 0,
            dma_hold: false,
            irq_age: 0,
            irq_raw: false,
            now: 0,
            wake_cost: 0,
            deadline: 0,
            last_boundary: 0,
            prev_boundary: 0,
            key_irq: false,
            sio_countdown: 0,
            link_on: false,
            link_child: false,
            link_waiting: false,
            link_tx: None,
            pf_active: false,
            pf_head: 0,
            pf_len: 0,
            pf_acc: 0,
        };
        // Stan rejestrów po BIOS-ie: macierze afiniczne BG2/BG3 = jedność, SOUNDBIAS = 0x200.
        for reg in [0x20, 0x26, 0x30, 0x36] {
            bus.io[reg..reg + 2].copy_from_slice(&0x100u16.to_le_bytes());
        }
        bus.io[0x88..0x8A].copy_from_slice(&0x200u16.to_le_bytes());
        bus.io[0..2].copy_from_slice(&0x0080u16.to_le_bytes());
        bus.io[0x300] = 1; // POSTFLG: BIOS zakończył start
        bus
    }

    // ---- przyciski --------------------------------------------------------------

    /// Ustawia stan przycisków (bit = 1 → wciśnięty). Może wywołać przerwanie keypad.
    pub fn set_keys(&mut self, pressed: u16) {
        self.keys = pressed & 0x3FF;
        self.update_keypad_irq();
    }

    /// Przerwanie klawiatury (KEYCNT): OR lub AND wybranych przycisków. Zgłaszane jest
    /// tylko przy zmianie warunku z „fałsz" na „prawda", a nie co klatkę, gdy przycisk jest trzymany.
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
            self.if_ |= IRQ_KEYPAD;
        }
        self.key_irq = hit;
    }

    // ---- przerwania ----------------------------------------------------------------

    pub fn raise_irq(&mut self, bit: u16) {
        self.if_ |= bit;
    }

    /// Czy któreś włączone przerwanie jest zgłoszone (budzi z Halt niezależnie od IME).
    pub fn wake_pending(&self) -> bool {
        self.ie & self.if_ != 0
    }

    // ---- czas -------------------------------------------------------------------------

    /// Przesuwa zegar peryferiów o wszystkie zebrane cykle (także te, które
    /// DMA dolicza w trakcie).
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
        self.deadline = 0; // stan peryferiów się zmienił: próg liczymy od nowa w `sync_if_due`
    }

    /// Synchronizuje peryferia tylko wtedy, gdy coś może się wydarzyć: minął termin najbliższego
    /// zdarzenia albo sygnał IRQ jest aktywny (wtedy liczy się każdy cykl, bo CPU przyjmie
    /// przerwanie po ściśle określonym opóźnieniu). Wynik jest identyczny jak przy synchronizacji
    /// po każdej instrukcji – peryferia po prostu nie są przeliczane, gdy nikt ich nie obserwuje
    /// (odczyty I/O i zapisy wideo synchronizują same).
    #[inline]
    pub fn sync_if_due(&mut self) {
        if self.cycles >= self.deadline || (self.ime && self.ie & self.if_ != 0) {
            self.sync();
            self.deadline = self.cycles_until_event();
        }
    }

    /// Dostęp do rejestrów I/O widzi stan peryferiów z chwili dostępu, a nie sprzed całej
    /// instrukcji: odczyt zegara/timera/VCOUNT liczy cykle do początku cyklu dostępu, a zapis
    /// działa po jego końcu. Bez tego timery „spóźniałyby się" o długość bieżącej instrukcji.
    #[inline]
    fn sync_before_io(&mut self, addr: u32) {
        if addr >> 24 == 4 {
            self.sync();
        }
    }

    /// Odczyt spod pustego adresu widzi, co jest na magistrali – także wartość z DMA, które
    /// wyzwoliło się w trakcie bieżącej instrukcji, więc PPU musi być najpierw doliczone.
    #[inline]
    fn sync_before_open_bus(&mut self, addr: u32) {
        if addr >= 0x1000_0000 && !self.in_dma {
            self.sync();
        }
    }

    /// Zapis do palety/VRAM/OAM w trakcie widocznej linii musi trafić w PPU „w odpowiednim"
    /// pikselu, więc zegar peryferiów dogania wtedy bieżący cykl (jak przy zapisie do I/O).
    #[inline]
    fn sync_before_video_write(&mut self, addr: u32) {
        if (5..=7).contains(&(addr >> 24)) && (self.ppu.vcount as usize) < HEIGHT {
            self.sync();
        }
    }

    /// Ile cykli można bezpiecznie przeskoczyć, gdy CPU śpi: do najbliższego zdarzenia, które
    /// mogłoby zgłosić przerwanie (koniec fazy linii PPU, przepełnienie timera, koniec transferu SIO).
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

    /// Wywoływane po każdej instrukcji CPU (po `sync`).
    pub fn mark_boundary(&mut self) {
        self.prev_boundary = self.last_boundary;
        // Zebrane, jeszcze nieprzeliczone cykle też należą do bieżącej chwili.
        self.last_boundary = self.now + self.cycles as u64;
    }

    /// Ile cykli jeszcze minie, zanim zgłoszone przerwanie stanie się widoczne dla CPU.
    pub fn cycles_until_irq_visible(&self) -> u32 {
        if !(self.ime && self.ie & self.if_ != 0) {
            return 0;
        }
        let last_len = (self.last_boundary - self.prev_boundary).min(u32::MAX as u64) as u32;
        (IRQ_DELAY + last_len).saturating_sub(self.irq_age)
    }

    /// Po drzemce w Halt nie ma „poprzedniej instrukcji": przerwanie, które obudziło CPU,
    /// jest widoczne od razu po standardowym opóźnieniu, a nie dopiero po długości snu.
    pub fn mark_idle_boundary(&mut self) {
        self.prev_boundary = self.now + self.cycles as u64;
        self.last_boundary = self.now + self.cycles as u64;
    }

    fn advance(&mut self, cycles: u32) {
        self.now += cycles as u64;
        self.advance_ppu(cycles);
        self.advance_timers(cycles);
        self.advance_sio(cycles);
        self.apu.advance(cycles, &self.io);
        self.age_irq(cycles);
    }

    /// Śledzi, od jak dawna warunek przerwania jest spełniony (sygnał dochodzi do CPU z opóźnieniem).
    fn age_irq(&mut self, cycles: u32) {
        let raw = self.ime && self.ie & self.if_ != 0;
        self.irq_age = if raw && self.irq_raw {
            self.irq_age.saturating_add(cycles)
        } else {
            0
        };
        self.irq_raw = raw;
    }

    /// Wywoływane po zmianie IE/IF/IME: nowo spełniony warunek zaczyna odliczanie od zera.
    fn irq_inputs_changed(&mut self) {
        let raw = self.ime && self.ie & self.if_ != 0;
        if !(raw && self.irq_raw) {
            // Warunek spełniony zapisem CPU (IE/IF/IME) nie przechodzi przez synchronizator,
            // który opóźnia sygnały ze sprzętu (nba hw-test: irq-delay).
            self.irq_age = if raw { IRQ_DELAY } else { 0 };
        }
        self.irq_raw = raw;
    }

    // ---- port szeregowy (SIO) --------------------------------------------------------------

    /// Zapis SIOCNT. Bez podłączonego kabla emulujemy samotną konsolę: transfer z zegarem
    /// wewnętrznym trwa tyle, co na sprzęcie, a odebrane dane to same jedynki (linia SI
    /// jest podciągnięta). Dzięki temu gry czekające na koniec transferu nie zawisają.
    fn sio_control_written(&mut self) {
        let cnt = self.io16(0x128);
        if cnt & 0x80 == 0 {
            self.sio_countdown = 0; // wyzerowanie bitu Start przerywa transfer
            self.link_waiting = false;
            self.link_tx = None;
            return;
        }
        if self.link_on && self.link_start(cnt) {
            return;
        }
        if self.sio_countdown != 0 || self.io16(0x134) & 0x8000 != 0 {
            return; // transfer już trwa albo port pracuje jako GPIO/JOY
        }
        self.sio_countdown = match (cnt >> 12) & 3 {
            // Normal 8/32 bit: 256 kHz (64 cykle/bit) lub 2 MHz (8 cykli/bit).
            mode @ (0 | 1) if cnt & 1 != 0 => {
                let bits = if mode == 0 { 8 } else { 32 };
                bits * if cnt & 2 != 0 { 8 } else { 64 }
            }
            // Multi-player bez partnera: ramka 18 bitów przy 9600/38400/57600/115200 bd i jeszcze
            // 512 cykli czekania na milczących graczy (mGBA suite: SIO timing).
            2 => 18 * [1748, 437, 291, 146][(cnt & 3) as usize] + 512,
            _ => 0, // zegar zewnętrzny i UART: bez partnera nic się nie zdarzy
        };
    }

    /// Z włączonym łączem transfer mastera (zegar wewnętrzny w Normal, każdy start w Multi) nie
    /// biegnie lokalnie, tylko czeka na odpowiedź od frontendu. Zwraca `true`, jeśli przejął start.
    fn link_start(&mut self, cnt: u16) -> bool {
        use crate::link::{LinkMode, LinkTransfer};
        if self.link_waiting || self.io16(0x134) & 0x8000 != 0 {
            return true;
        }
        let Some(mode) = LinkMode::from_bits(cnt >> 12) else {
            return false;
        };
        if mode == LinkMode::Multi && self.link_child {
            // GBATEK: w trybie Multi-Player transfer zaczyna tylko rodzic; dziecku bit Start
            // ustawia sprzęt, więc jego własny zapis nic nie robi.
            self.io[0x128] &= !0x80;
            return true;
        }
        let internal = cnt & 1 != 0;
        if mode != LinkMode::Multi && !internal {
            return true; // slave w trybie Normal: czeka na zegar mastera (uzbrojony)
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

    /// SIOCNT w odczycie. W trybie Multi-Player z podłączonym kablem bity 2–3 to linie
    /// terminali (GBATEK): SI (bit 2) = 0 rodzic / 1 dziecko, SD (bit 3) = 1 „wszystkie
    /// konsole gotowe”. Gry sprawdzają je, zanim w ogóle zaczną transfer.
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
        self.sio_countdown = 0;
        let cnt = self.io16(0x128);
        match (cnt >> 12) & 3 {
            0 => self.io[0x12A] = 0xFF,
            1 => self.io[0x120..0x124].fill(0xFF),
            _ => {
                // Multi-player: SIOMULTI0 = własne dane, reszta graczy milczy (0xFFFF).
                let send = [self.io[0x12A], self.io[0x12B]];
                self.io[0x120..0x122].copy_from_slice(&send);
                self.io[0x122..0x128].fill(0xFF);
                self.io[0x128] &= !0x30; // numer gracza = 0 (master)
            }
        }
        self.io[0x128] &= !0x80;
        if cnt & 0x4000 != 0 {
            self.if_ |= IRQ_SERIAL;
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

    /// Najbliższy cykl linii, w którym PPU ma coś do zrobienia (HBlank, koniec linii).
    fn next_ppu_event(cycle: u32) -> u32 {
        if cycle < Ppu::LATCH_CYCLE {
            Ppu::LATCH_CYCLE
        } else if cycle < CYCLES_VISIBLE {
            CYCLES_VISIBLE
        } else {
            CYCLES_LINE
        }
    }

    /// Dorysowuje piksele bieżącej linii, które do tej chwili zdążyły wyjść z PPU. Wołane tuż
    /// przed zmianą rejestru/pamięci, którą PPU widzi w trakcie linii. Zakłada zsynchronizowany PPU.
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
            self.if_ |= IRQ_HBLANK;
        }
    }

    fn next_line(&mut self) {
        if (self.ppu.vcount as usize) < HEIGHT {
            self.ppu.advance_refs(&self.io); // punkty odniesienia BG2/BG3 dla następnej linii
        }
        self.ppu.cycle = 0;
        self.ppu.hblank = false;
        self.ppu.begin_line();
        self.ppu.vcount = (self.ppu.vcount + 1) % LINES_TOTAL;
        match self.ppu.vcount {
            160 => {
                self.frame_ready = true;
                if self.io[4] & 0x08 != 0 {
                    self.if_ |= IRQ_VBLANK;
                }
                self.dma_trigger(1);
            }
            0 => self.ppu.latch_refs(&self.io),
            _ => {}
        }
        if self.ppu.vcount == self.io[5] as u16 && self.io[4] & 0x20 != 0 {
            self.if_ |= IRQ_VCOUNT;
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

    // ---- timery ------------------------------------------------------------------------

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
                continue; // wyłączony albo zliczający przepełnienia poprzedniego
            }
            let shift = PRESCALER_SHIFT[(ctl & 3) as usize];
            let t = &mut self.timers[i];
            let burned = t.delay.min(cycles);
            t.delay -= burned;
            t.acc += cycles - burned;
            let ticks = t.acc >> shift;
            t.acc &= (1 << shift) - 1;
            if ticks > 0 {
                self.timer_tick(i, ticks);
            }
        }
    }

    fn timer_tick(&mut self, i: usize, ticks: u32) {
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
        self.timer_overflow(i, overflows);
    }

    fn timer_overflow(&mut self, i: usize, n: u32) {
        if self.timer_control(i) & 0x40 != 0 {
            self.if_ |= IRQ_TIMER0 << i;
        }
        if i < 2 {
            for _ in 0..n.min(64) {
                let need = self.apu.on_timer_overflow(i, &self.io);
                for (f, &want) in need.iter().enumerate() {
                    if want {
                        self.dma_sound_request(f);
                    }
                }
            }
        }
        if i < 3 {
            let next = i + 1;
            let ctl = self.timer_control(next);
            if ctl & 0x84 == 0x84 {
                self.timer_tick(next, n);
            }
        }
    }

    fn timer_control_written(&mut self, i: usize) {
        let enabled = self.timer_control(i) & 0x80 != 0;
        if enabled && !self.timers[i].enabled {
            self.timers[i].counter = self.timer_reload(i);
            // Pierwszy tick przychodzi dopiero cykl po zapisie (test timer/start-stop z nba hw-test).
            self.timers[i].delay = 1;
            // Preskaler to wspólny dzielnik zegara, który biegnie od startu konsoli: timer
            // włączony w połowie okresu dostaje pierwszy tick wcześniej (mGBA: timer count-up).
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
            return; // już włączony: zmiana innych bitów nie przeładowuje adresów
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
            // DMA rusza dopiero 2 cykle po zapisie; do tego czasu szyna należy do CPU
            // (mGBA suite: w kodzie z IWRAM kolejna instrukcja zdąży się wykonać).
            self.dma_armed |= 1 << ch;
            self.dma_due = self.now + self.cycles as u64 + DMA_START_DELAY;
        }
    }

    /// Wołane przed każdym dostępem CPU do szyny: czekający DMA przejmuje ją, gdy minęło opóźnienie.
    #[inline]
    fn poll_dma(&mut self) {
        if self.dma_armed != 0 && !self.in_dma && self.now + self.cycles as u64 >= self.dma_due {
            self.flush_dma();
        }
    }

    /// Uruchamia od razu wszystkie czekające kanały (w kolejności priorytetu).
    pub fn flush_dma(&mut self) {
        if self.in_dma {
            return;
        }
        let armed = std::mem::take(&mut self.dma_armed);
        for ch in 0..4 {
            if armed >> ch & 1 != 0 && self.dma[ch].active {
                self.run_dma(ch, false);
            }
        }
    }

    fn dma_count_register(&self, ch: usize) -> u32 {
        let raw = self.io16(self.dma_reg(ch, 8)) as u32;
        let max = if ch == 3 { 0x1_0000 } else { 0x4000 };
        let raw = if ch == 3 { raw } else { raw & 0x3FFF };
        if raw == 0 { max } else { raw }
    }

    /// Uruchamia kanały czekające na dane zdarzenie (1 = VBlank, 2 = HBlank).
    fn dma_trigger(&mut self, timing: u16) {
        if self.dma_hold {
            return;
        }
        if self.in_dma {
            self.dma_pending |= 1 << timing; // trwa inny transfer – kanał ruszy po jego końcu
            return;
        }
        let at = self.now - self.ppu_lag;
        for ch in 0..4 {
            // Wyzwolenie w trakcie własnego transferu przepada, jak na sprzęcie. Bez tego DMA
            // dłuższe niż linia odpalałoby się na własnych zaległych cyklach bez końca.
            if self.dma[ch].active
                && (self.dma_control(ch) >> 12) & 3 == timing
                && at >= self.dma_busy_until[ch]
            {
                self.run_dma(ch, false);
            }
        }
    }

    /// Żądanie danych od FIFO `fifo` (0 = A, 1 = B) – uruchamia DMA1/DMA2 w trybie specjalnym.
    fn dma_sound_request(&mut self, fifo: usize) {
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
                self.run_dma(ch, true);
            }
        }
    }

    /// Uruchamia kanały, których wyzwolenie przyszło w trakcie innego transferu (`finished`).
    fn run_pending_dma(&mut self, finished: usize) {
        let pending = std::mem::take(&mut self.dma_pending);
        if self.dma_draining {
            // Transfer dłuższy niż linia dostaje nowe wyzwolenie, zanim skończy – wywoływany od
            // razu z wnętrza siebie przepełniłby stos. Zaległe kanały czekają więc do
            // następnego dostępu CPU; ten, który właśnie skończył, na następne zdarzenie.
            for ch in (0..4).filter(|&ch| ch != finished) {
                let timing = (self.dma_control(ch) >> 12) & 3;
                if self.dma[ch].active && pending >> timing & 1 != 0 {
                    self.dma_armed |= 1 << ch;
                    self.dma_due = self.now + self.cycles as u64 + 1;
                }
            }
            // O dane dla dźwięku FIFO poprosi ponownie samo.
            self.dma_sound_pending = [false; 2];
            return;
        }
        self.dma_draining = true;
        for timing in 1..=2u16 {
            if pending >> timing & 1 != 0 {
                self.dma_trigger(timing);
            }
        }
        for fifo in 0..2 {
            if std::mem::take(&mut self.dma_sound_pending[fifo]) {
                self.dma_sound_request(fifo);
            }
        }
        self.dma_draining = false;
    }

    /// Odczyt źródła przez DMA. Adresy poniżej 0x02000000 (BIOS) są dla DMA nieczytelne:
    /// zwracają zatrzask kanału i go nie zmieniają; każdy inny odczyt zatrzask odświeża.
    /// `seq` mówi, czy dostęp do ROM-u jest seryjny (zob. `run_dma`).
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
            // Kartridż ma własny licznik adresu: odczyt seryjny oddaje dane spod licznika + 2,
            // a nie spod adresu z magistrali (nba hw-test: dma/burst-into-tears – po zapisie do ROM-u
            // kolejny odczyt „kontynuuje" od adresu zapisu).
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

    /// Czy następny dostęp DMA do ROM-u (po pierwszym) może być seryjny: licznik kartridża
    /// nie może przekroczyć granicy 128 KiB.
    fn rom_counter_seq(&self) -> bool {
        self.rom_latch.wrapping_add(2) & 0x1_FFFF != 0
    }

    /// Ustawia, czy najbliższy dostęp pod `addr` ma być policzony jako seryjny (dotyczy tylko ROM-u).
    fn set_dma_seq(&mut self, _addr: u32, seq: bool) {
        self.seq_override = Some(seq); // regułę 128 KiB DMA stosuje samo, na liczniku kartridża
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
        // Jeden cykl wewnętrzny przed pierwszym odczytem i jeden po ostatnim zapisie (GBATEK:
        // 2I). Transfery wyzwalane przez PPU/APU doliczają tu jeszcze 2 cykle opóźnienia startu,
        // które dla transferu natychmiastowego upłynęły już w `poll_dma`.
        let immediate = !sound && (ctl >> 12) & 3 == 0;
        self.cycles += if immediate { 1 } else { 3 };

        let step = |addr: u32, mode: u16| match mode {
            1 => addr.wrapping_sub(size),
            2 => addr,
            _ => addr.wrapping_add(size),
        };
        let dst_mode = if sound { 2 } else { dst_ctl };
        self.in_dma = true;
        // Kartridż ma własny licznik adresu. Pierwszy dostęp do ROM-u w transferze (odczyt ma
        // pierwszeństwo przed zapisem) jest nieseryjny i ustawia licznik; kolejne są seryjne:
        // licznik rośnie o rozmiar (niezależnie od kierunku adresów DMA), a gdy jego 17 młodszych
        // bitów jest zerowych (przejście przez granicę 128 KiB), dostęp znów jest nieseryjny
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
                // Empirycznie (hw-test: DMA DEC 0801FFF0): transfer zaczynający się odczytem spod
                // adresu na granicy 128 KiB (innej niż początek kartridża) trwa o 2 cykle dłużej.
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
                // 16-bitowy zapis bierze dolną lub górną połowę zatrzasku, zależnie od adresu.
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
        self.next_seq = u32::MAX; // pierwszy dostęp CPU po DMA jest nieseryjny
        // Na magistrali zostaje ostatnia przesłana wartość: odczyt spod pustego adresu widzi ją,
        // dopóki CPU nie pobierze następnego opcodu (mgba-suite: „DMA Prefetch”).
        if let Some(v) = on_bus {
            self.open_bus = v;
        }
        self.in_dma = false;
        self.cycles += 1;
        self.dma_busy_until[ch] = began_on_screen + (self.now + self.cycles as u64 - began);
        self.run_pending_dma(ch);

        if ctl & 0x4000 != 0 {
            self.if_ |= IRQ_DMA0 << ch;
        }
        let timing = (ctl >> 12) & 3;
        if ctl & 0x200 != 0 && timing != 0 {
            // Powtarzanie: licznik przeładowany, adres docelowy opcjonalnie.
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

    // ---- rejestry I/O -----------------------------------------------------------------------

    #[inline]
    fn io16(&self, off: usize) -> u16 {
        u16::from_le_bytes([self.io[off], self.io[off + 1]])
    }

    /// Które bity rejestru da się odczytać (GBATEK; zgodne z testami „I/O read” z mGBA suite).
    /// `None` – rejestr tylko do zapisu albo nieużywane słowo: odczyt zwraca „open bus”.
    fn io_read_mask(off: usize) -> Option<u16> {
        Some(match off {
            0x08 | 0x0A => 0xDFFF, // BG0CNT/BG1CNT: bit 13 (zawijanie) istnieje tylko w BG2/BG3
            0x48 | 0x4A => 0x3F3F, // WININ, WINOUT
            0x50 => 0x3FFF,        // BLDCNT
            0x52 => 0x1F1F,        // BLDALPHA
            // Dźwięk: częstotliwości, długości i bit wyzwalający są tylko do zapisu.
            0x60 => 0x007F,
            0x62 | 0x68 => 0xFFC0,
            0x64 | 0x6C | 0x74 => 0x4000,
            0x70 => 0x00E0,
            0x72 => 0xE000,
            0x78 => 0xFF00,
            0x7C => 0x40FF,
            0x80 => 0xFF77,
            0x82 => 0x770F,
            // Górne połówki słów, których dolna połówka istnieje, czytają się jako zero.
            0x66 | 0x6A | 0x6E | 0x76 | 0x7A | 0x7E | 0x86 | 0x8A => 0,
            0x136 | 0x142 | 0x15A | 0x206 | 0x20A | 0x302 => 0,
            // DMA: liczniki czytają się jako zero, rejestry sterujące mają nieużywane bity.
            0xB8 | 0xC4 | 0xD0 | 0xDC => 0,
            0xBA | 0xC6 | 0xD2 => 0xF7E0,
            0xDE => 0xFFE0,
            0x10..=0x47 | 0x4C..=0x4F | 0x54..=0x5F | 0x8C..=0x8F | 0xA0..=0xAF => return None,
            0xB0..=0xFF | 0x110..=0x11F | 0x12C..=0x12F | 0x138..=0x13F => return None,
            0x144..=0x14F | 0x15C..=0x1FF | 0x20C..=0x2FF | 0x304..=0x3FF => return None,
            _ => 0xFFFF,
        })
    }

    /// Rejestry portu szeregowego: to, co widać, zależy od trybu wybranego w RCNT i SIOCNT.
    fn sio_read16(&self, off: usize) -> u16 {
        let cnt = self.io16(0x128);
        let mode = (cnt >> 12) & 3;
        let value = self.io16(off);
        match off {
            // SIOMULTI0–3 / SIODATA32: odebrane dane w Multi-Player, rejestr danych w Normal-32.
            0x120..=0x126 => match mode {
                2 => value,
                1 if off < 0x124 => value,
                _ => 0,
            },
            0x128 => match mode {
                // UART: bufor odbiorczy pusty (bit 5), brak błędu i zajętości nadajnika.
                3 => (cnt & 0x7F8F) | 0x20,
                2 => self.siocnt_read() & 0x7FFF,
                _ => self.siocnt_read() & 0x7F8F,
            },
            0x12A if mode == 3 => 0, // UART: nic nie przyszło
            0x134 => {
                let rcnt = value & 0xC1FF;
                match rcnt >> 14 {
                    3 => rcnt & !0x0003,             // JOY bus
                    2 => rcnt,                       // GPIO
                    _ if mode < 2 => rcnt & !0x000A, // Normal: linie SD i SO w stanie niskim
                    _ => rcnt,
                }
            }
            // JOY bus nie jest emulowany: zostają tylko bity, które gra sama ustawia.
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
            self.ppu_catch_up(); // zmiana rejestru wideo w trakcie linii: dokończ piksele sprzed zapisu
        }
        match off {
            0x04 => self.io[4] = v & 0x38,
            0x06 | 0x07 | 0x130 | 0x131 => {}
            0x28..=0x2F | 0x38..=0x3F => {
                self.io[off] = v;
                // Wewnętrzny punkt odniesienia przeładuje się na początku następnej linii
                // (w VBlanku – na początku klatki).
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
            // SIOMULTI0–3 w trybie Multi-Player przyjmują tylko dane z łącza.
            0x120..=0x127 if (self.io[0x129] >> 4) & 3 == 2 => {}
            0x128 => {
                // Numer gracza i flaga błędu (bity 4–6) są tylko do odczytu.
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
                self.irq_inputs_changed();
            }
            0x202 | 0x203 => {
                self.if_ &= !((v as u16) << ((off & 1) * 8));
                self.irq_inputs_changed();
            }
            0x204 => self.waitcnt = (self.waitcnt & 0xFF00) | v as u16,
            0x205 => {
                self.waitcnt = (self.waitcnt & 0x00FF) | ((v as u16 & 0x7F) << 8);
                if self.waitcnt & 0x4000 == 0 {
                    self.pf_active = false; // wyłączenie prefetch opróżnia bufor
                }
            }
            0x208 => {
                self.ime = v & 1 != 0;
                self.irq_inputs_changed();
            }
            // POSTFLG: bit 0 ustawia BIOS po starcie; zapis zer go nie kasuje (nba hw-test: haltcnt).
            0x300 => self.io[0x300] |= v & 1,
            // HALTCNT: uśpienie działa tylko z kodu BIOS-u (także naszego HLE); bezpośredni zapis
            // z gry nic nie robi (nba hw-test: haltcnt). Halt i Stop traktujemy tak samo.
            0x301 => {
                if self.pc_in_bios {
                    self.halted = true;
                }
            }
            _ => self.io[off] = v,
        }
    }

    // ---- mapa pamięci -----------------------------------------------------------------------

    /// Koszt pierwszego (nieseryjnego) i kolejnego (seryjnego) dostępu 16-bitowego do ROM-u
    /// w obszarze `addr`, wraz z 1 cyklem bazowym. Wait states z WAITCNT (GBATEK: GBA System Control).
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

    /// Dostęp jest seryjny, gdy adres kontynuuje poprzedni. Cartridge ma 17-bitowy licznik adresu,
    /// więc przejście ROM → ROM przez granicę 128 KiB zawsze jest nieseryjne; wejście w ROM
    /// z innego obszaru (np. LDM z 0x07FFFFF8 przez 0x08000000) nie – licznik jeszcze nie ruszył
    /// (nba hw-test: bus/128kb-boundary).
    fn is_sequential(&mut self, addr: u32) -> bool {
        if let Some(forced) = self.seq_override.take() {
            return forced;
        }
        // Seryjny dostęp do ROM-u wymaga, by poprzedni dostęp też szedł do kartridża (licznik adresu
        // kartridża jest wtedy aktywny) i nie przekraczał granicy 128 KiB.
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
            // Paleta i VRAM mają 16-bitową magistralę (słowo = 2 cykle), OAM – 32-bitową (zawsze 1 cykl).
            5 | 6 => {
                if wide {
                    2
                } else {
                    1
                }
            }
            7 => 1,
            8..=0xD => {
                // Dostęp do danych w ROM-ie zrywa strumień prefetch (kod pobierany z bufora
                // idzie inną ścieżką – `fetch_cost`).
                self.pf_active = false;
                let (nonseq, seq_cost) = self.rom_timing(addr);
                let first = if seq { seq_cost } else { nonseq };
                return if wide { first + seq_cost } else { first };
            }
            0xE | 0xF => 1 + [4, 3, 2, 8][(self.waitcnt & 3) as usize],
            _ => 1,
        };
        self.prefetch_advance(cost);
        cost
    }

    /// Prefetcher pobiera kolejne półsłowa ROM-u, gdy magistrala jest wolna (CPU wykonuje
    /// instrukcje z RAM-u lub liczy wewnętrznie); każde trwa tyle, co dostęp seryjny.
    fn prefetch_advance(&mut self, cycles: u32) {
        if !self.pf_active {
            return;
        }
        let seq_cost = self.rom_timing(self.pf_head).1;
        self.pf_acc += cycles;
        while self.pf_acc >= seq_cost && self.pf_len < PREFETCH_CAPACITY {
            self.pf_acc -= seq_cost;
            self.pf_len += 1;
        }
        if self.pf_len >= PREFETCH_CAPACITY {
            self.pf_acc = 0; // bufor pełny: prefetcher czeka
        }
    }

    /// Koszt pobrania opcodu z ROM-u przy włączonym buforze prefetch (WAITCNT bit 14).
    /// Trafienie w bufor kosztuje 1 cykl na półsłowo; chybienie (skok) zaczyna strumień od nowa.
    fn fetch_cost(&mut self, addr: u32, size: u32) -> u32 {
        let (nonseq, seq_cost) = self.rom_timing(addr);
        let cost;
        if self.pf_active && addr == self.pf_head {
            let mut total = 0;
            for _ in 0..size / 2 {
                if self.pf_len > 0 {
                    self.pf_len -= 1;
                    self.pf_head += 2;
                    total += 1;
                    self.prefetch_advance(1);
                } else {
                    // Bufor pusty: czekamy na dokończenie trwającego pobierania.
                    total += seq_cost - self.pf_acc.min(seq_cost - 1);
                    self.pf_acc = 0;
                    self.pf_head += 2;
                }
            }
            cost = total;
        } else {
            // Pobranie kodu po dostępie do danych w innym obszarze nadal jest seryjne, jeśli adres jest ciągły.
            let seq = addr == self.next_seq && !(addr & 0x1_FFFF == 0 && self.last_was_rom);
            let first = if seq { seq_cost } else { nonseq };
            cost = if size == 4 { first + seq_cost } else { first };
            self.pf_active = true;
            self.pf_head = addr.wrapping_add(size);
            self.pf_len = 0;
            self.pf_acc = 0;
        }
        self.next_seq = addr.wrapping_add(size);
        self.last_was_rom = true;
        cost
    }

    /// Przelicza adres VRAM na indeks w tablicy. 0x06018000–0x0601FFFF to lustro OBJ VRAM
    /// (0x06010000–0x06017FFF); w trybach bitmapowych (3–5) dolna połowa tego lustra
    /// (0x06018000–0x0601BFFF) jest „dziurą": odczyt daje 0, zapis jest ignorowany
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
                    // Ochrona odczytu: spoza BIOS-u widać tylko ostatnio pobrany opcod.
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
            // Szybka ścieżka: zwykły ROM poza oknem GPIO (0x080000C4–C9) i poza EEPROM (0x0D…).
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
            // SRAM ma 8-bitową szynę i widzi pełny adres, także nieparzysty.
            0xE | 0xF => {
                let b = self.cart.backup_read8(addr) as u16;
                b | b << 8
            }
            _ => self.open_bus16(a),
        }
    }

    /// Odczyt spod nieużywanego adresu zwraca to, co wisi na magistrali: ostatnio pobrany opcod.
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
            // 8-bitowe zapisy do palety i VRAM tła duplikują bajt na całe półsłowo; OAM je ignoruje.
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
                        // SIOCNT: zapis półsłowa jest niepodzielny – tryb (starszy bajt) musi być
                        // znany, zanim młodszy bajt z bitem Start uruchomi transfer.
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
        let v = if self.waitcnt & 0x4000 != 0 && (8..=0xD).contains(&(addr >> 24)) {
            self.cycles += self.fetch_cost(addr, 2);
            self.read16_raw(addr)
        } else {
            self.code_fetch = true;
            let v = self.read16(addr);
            self.code_fetch = false;
            v
        };
        self.open_bus = v as u32 | (v as u32) << 16;
        if self.pc_in_bios {
            self.bios_latch = self.open_bus;
        }
        v
    }

    fn fetch32(&mut self, addr: u32) -> u32 {
        self.poll_dma();
        self.pc_in_bios = addr < 0x4000;
        let v = if self.waitcnt & 0x4000 != 0 && (8..=0xD).contains(&(addr >> 24)) {
            self.cycles += self.fetch_cost(addr, 4);
            self.read32_raw(addr)
        } else {
            self.code_fetch = true;
            let v = self.read32(addr);
            self.code_fetch = false;
            v
        };
        self.open_bus = v;
        if self.pc_in_bios {
            self.bios_latch = v;
        }
        v
    }

    fn set_bios_latch(&mut self, value: u32) {
        // Wywoływane na początku każdej funkcji HLE: od tej chwili „kod BIOS-u" działa w naszym imieniu.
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
        // W cyklach wewnętrznych CPU nie potrzebuje szyny: czekający DMA może ją przejąć w ich
        // trakcie, a reszta tych cykli upływa równolegle z transferem.
        if self.dma_armed != 0 && !self.in_dma {
            let now = self.now + self.cycles as u64;
            if now + u64::from(cycles) > self.dma_due {
                self.cycles += self.dma_due.saturating_sub(now) as u32;
                self.flush_dma();
                return;
            }
        }
        self.cycles += cycles;
        self.prefetch_advance(cycles);
        // „Prefetch Disable Bug” (GBATEK): bez bufora prefetch pobranie opcodu z ROM-u po cyklu
        // wewnętrznym (MUL, przesunięcie o rejestr, LDR…) jest nieseryjne.
        if self.waitcnt & 0x4000 == 0 {
            self.next_seq = u32::MAX;
        }
    }

    fn irq_pending(&self) -> bool {
        let last_len = (self.last_boundary - self.prev_boundary).min(u32::MAX as u64) as u32;
        self.ime && self.ie & self.if_ != 0 && self.irq_age >= IRQ_DELAY + last_len
    }
}

impl Snapshot for SysBus {
    /// BIOS i ROM nie są zapisywane (stałe). Stan przycisków ustawia frontend co klatkę.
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
        // Dawne pola „kredytu” DMA – zostają w formacie, żeby stare stany nadal się wczytywały.
        // Czekającego DMA tu nie ma: `run_frame` kończy go przed zapisaniem stanu.
        w.u32(0);
        w.bool(false);
        w.bool(self.key_irq);
        w.u32(self.sio_countdown);
        w.u32(self.wake_cost);
        w.u32(self.irq_age);
        w.bool(self.irq_raw);
        w.bool(self.pf_active);
        w.u32(self.pf_head);
        w.u32(self.pf_len);
        w.u32(self.pf_acc);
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
        let _ = (r.u32(), r.bool()); // dawne pola „kredytu” DMA
        self.dma_armed = 0;
        self.key_irq = r.bool();
        self.sio_countdown = r.u32();
        self.wake_cost = r.u32();
        self.irq_age = r.u32();
        self.irq_raw = r.bool();
        self.pf_active = r.bool();
        self.pf_head = r.u32();
        self.pf_len = r.u32().min(PREFETCH_CAPACITY);
        self.pf_acc = r.u32();
        self.dma_busy_until = [0; 4]; // czas mógł się cofnąć (przewijanie)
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
        // STR włączający IME: instrukcja po nim zdąży się jeszcze wykonać.
        b.mark_boundary();
        b.advance(1);
        b.write16(0x0400_0208, 1);
        b.mark_boundary();
        assert!(!b.irq_pending());
        b.advance(1);
        b.mark_boundary();
        assert!(b.irq_pending());
    }

    #[test]
    fn hardware_interrupts_reach_the_cpu_later_than_enabled_ones() {
        let mut b = bus();
        b.write16(0x0400_0200, IRQ_VBLANK);
        b.write16(0x0400_0208, 1);
        b.mark_boundary();
        b.raise_irq(IRQ_VBLANK); // zgłoszenie ze sprzętu w trakcie instrukcji
        for cycle in 0..4 {
            b.advance(1);
            b.mark_boundary();
            assert!(!b.irq_pending(), "za wcześnie (cykl {cycle})");
        }
        b.advance(1);
        b.mark_boundary();
        assert!(b.irq_pending());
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
        b.advance(0x18); // pierwszy tick dopiero po 1 cyklu opóźnienia startu
        assert_eq!(b.if_ & (IRQ_TIMER0), IRQ_TIMER0);
        assert_eq!(b.read16(0x0400_0100), 0xFFF7); // przepełnienie po 0x10 tickach, potem 7 od reload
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
        b.idle(2); // 2 jednostki, enable, natychmiast
        assert_eq!(b.read16(0x0200_0100), 0x1111);
        assert_eq!(b.read16(0x0200_0102), 0x2222);
        assert_eq!(
            b.read16(0x0400_00DE) & 0x8000,
            0,
            "DMA wyłącza się po transferze"
        );
    }

    #[test]
    fn hblank_dma_runs_each_visible_line_when_repeating() {
        let mut b = bus();
        b.write32(0x0200_0000, 0xAABB_CCDD);
        b.write32(0x0400_00D4, 0x0200_0000);
        b.write32(0x0400_00D8, 0x0200_0200);
        b.write16(0x0400_00DC, 1); // jedna jednostka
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
        // LDR z literału w ROM-ie: adres kolejnego opcodu jest ciągły, ale po dostępie do danych
        // pobranie kodu jest nieseryjne (nba: pipe.access = Nonsequential; hw-test haltcnt TIME ROM).
        let mut b = bus();
        b.fetch32(0x0800_0000);
        b.read32(0x0800_0100); // dane
        b.cycles = 0;
        b.fetch32(0x0800_0104); // kontynuacja adresu danych
        assert_eq!(b.cycles, 8); // N + S zamiast S + S
        b.cycles = 0;
        b.fetch32(0x0800_0108); // dalej już seryjnie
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
        b.read16(0x0800_0002); // dostęp do IO przerwał sekwencję
        b.cycles = 0;
        b.read16(0x0800_0004);
        assert_eq!(b.cycles, 2);
    }

    #[test]
    fn keypad_irq_fires_on_rising_edge_only() {
        let mut b = bus();
        b.write16(0x0400_0132, 0x4000 | 0x0001); // przerwanie na A
        b.set_keys(1);
        assert_ne!(b.if_ & IRQ_KEYPAD, 0);
        b.if_ = 0;
        b.set_keys(1); // przycisk wciąż trzymany – bez nowego przerwania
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
        // Normal 8 bit, zegar wewnętrzny 2 MHz, IRQ, Start.
        b.write16(0x0400_0128, 0x4000 | 0x0080 | 0x0003);
        assert_ne!(b.read16(0x0400_0128) & 0x80, 0);
        b.advance(8 * 8);
        assert_eq!(
            b.read16(0x0400_0128) & 0x80,
            0,
            "Start powinien się wyzerować"
        );
        assert_eq!(b.read8(0x0400_012A), 0xFF);
        assert_ne!(b.if_ & IRQ_SERIAL, 0);
    }

    #[test]
    fn serial_control_halfword_write_uses_the_new_mode() {
        let mut b = bus();
        // Najpierw tryb Normal 8 bit, potem jednym zapisem Normal 32 bit + Start: tryb ma być nowy.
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
            assert_eq!(b.read16(0x0400_0000 + reg), visible, "rejestr {reg:#x}");
        }
        assert_eq!(b.read16(0x0400_00B8), 0, "licznik DMA czyta się jako zero");
        assert_eq!(b.read16(0x0400_0066), 0, "górna połówka SOUND1CNT_X");
    }

    #[test]
    fn serial_registers_depend_on_the_selected_mode() {
        let mut b = bus();
        b.write16(0x0400_0128, 0x2000); // Multi-Player
        b.write16(0x0400_0120, 0xFFFF);
        assert_eq!(b.read16(0x0400_0120), 0, "SIOMULTI0 jest tylko do odczytu");
        b.write16(0x0400_0128, 0x1000); // Normal 32
        b.write32(0x0400_0120, 0x1234_5678);
        assert_eq!(b.read32(0x0400_0120), 0x1234_5678);
        b.write16(0x0400_0128, 0x3000); // UART
        assert_eq!(b.read16(0x0400_0128), 0x3020, "bufor odbiorczy pusty");
        b.write16(0x0400_0128, 0x0000); // Normal 8: SD i SO czytają się jako 0
        b.write16(0x0400_0134, 0x00FF);
        assert_eq!(b.read16(0x0400_0134), 0x00F5);
    }

    #[test]
    fn prefetch_buffer_makes_sequential_code_fetches_cheap() {
        let mut b = bus();
        b.write16(0x0400_0204, 0x4000); // prefetch włączony, WS0 domyślne (4/2)
        b.cycles = 0;
        b.fetch16(0x0800_0000); // chybienie: 1 + 4
        assert_eq!(b.cycles, 5);
        b.idle(12); // prefetcher dobiera 4 półsłowa (po 3 cykle)
        b.cycles = 0;
        for i in 1..=4 {
            b.fetch16(0x0800_0000 + i * 2);
        }
        assert_eq!(b.cycles, 4, "trafienia w bufor kosztują 1 cykl");
        // Skok daleko: strumień zaczyna się od nowa.
        b.cycles = 0;
        b.fetch16(0x0800_1000);
        assert_eq!(b.cycles, 5);
    }

    #[test]
    fn prefetch_stalls_when_buffer_is_empty() {
        let mut b = bus();
        b.write16(0x0400_0204, 0x4000);
        b.fetch16(0x0800_0000);
        b.cycles = 0;
        b.fetch16(0x0800_0002); // nic nie zdążyło się pobrać: pełny koszt seryjny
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
            "po zerwaniu strumienia pobranie jest nieseryjne"
        );
    }

    #[test]
    fn rom_boundary_128k_breaks_sequence_only_between_rom_accesses() {
        let mut b = bus();
        // ROM → ROM przez granicę 128 KiB: nieseryjnie (1 + 4 + 1 + 2 dla słowa).
        b.read32(0x0801_FFFC);
        b.cycles = 0;
        b.read32(0x0802_0000);
        assert_eq!(b.cycles, 8);
        // OAM → ROM pod ciągłym adresem: licznik kartridża nie był aktywny, więc nieseryjnie.
        b.read32(0x0700_03FC);
        b.next_seq = 0x0800_0000;
        b.last_was_rom = false;
        b.cycles = 0;
        b.read32(0x0800_0000);
        assert_eq!(b.cycles, 8);
        // ROM → ROM pod ciągłym adresem (nie na granicy 128 KiB): seryjnie.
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
        b.idle(2); // 32-bit, 1 jednostka, enable
        assert_eq!(b.read32(0x0300_0100), 0xDEAD_C0DE);
        b.write32(0x0400_00D4, 0x0000_0000); // źródło w BIOS-ie
        b.write32(0x0400_00D8, 0x0300_0200);
        b.write32(0x0400_00DC, 0x8400_0001);
        b.idle(2);
        assert_eq!(
            b.read32(0x0300_0200),
            0xDEAD_C0DE,
            "BIOS jest nieczytelny dla DMA – wraca zatrzask"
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
        b.advance(63); // włączony cykl przed granicą podzielnika /64
        b.write16(0x0400_0102, 0x0081);
        let enabled_at = b.now;
        b.advance(64 - (enabled_at % 64) as u32);
        assert_eq!(
            b.read16(0x0400_0100),
            1,
            "pierwszy tick na granicy, nie po 64"
        );
        b.advance(64);
        assert_eq!(b.read16(0x0400_0100), 2);
    }

    #[test]
    fn halt_request_from_game_code_is_ignored() {
        let mut b = bus();
        b.write8(0x0400_0301, 0);
        assert!(!b.halted);
        b.set_bios_latch(0); // kod BIOS-u (HLE) działa w naszym imieniu
        b.write8(0x0400_0301, 0);
        assert!(b.halted);
    }
}
