//! Wątek emulacji: własny zegar (karta dźwiękowa albo timer), przewijanie wstecz, stany, zapis na dysk.
//!
//! Interfejs użytkownika rozmawia z wątkiem przez [`Shared`] (flagi atomowe i ostatnia klatka)
//! oraz kolejkę poleceń [`Cmd`]; wątek odpowiada zdarzeniami [`Event`].

use std::path::{Path, PathBuf};
use std::sync::atomic::{
    AtomicBool, AtomicI16, AtomicU8, AtomicU16, AtomicU32, AtomicU64, Ordering::Relaxed,
};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use gba_core::Gba;
use gba_core::cheats::Cheat;
use gba_core::gba::RomInfo;
use gba_core::gpio::SensorInput;
use gba_core::ppu::{HEIGHT, WIDTH};
use gba_core::rtc::RtcTime;
use gba_core::state::Rewind;

use crate::i18n::{t, tf};
use crate::keymap::Action;
use crate::link;
use crate::mic::Mic;
use crate::record::{self, Recorder};
use crate::{audio, input, png, video};

/// Co ile klatek emulacji zapisujemy punkt przewijania i ile ich pamiętamy (~40 s gry).
const REWIND_EVERY: u32 = 2;
const REWIND_DEPTH: usize = 1200;
/// Opóźnienie audio, do którego dobijamy: ok. 50 ms.
const TARGET_QUEUE: usize = audio::TARGET_QUEUE_FRAMES;
/// Wartość `speed` oznaczająca turbo bez limitu (jak najszybciej).
pub const UNCAPPED: u32 = 0;
const FRAME_TIME: Duration = Duration::from_nanos(16_742_706); // 1e9 * 280896 / 16777216
/// Co ile klatek odświeżamy dane okien diagnostycznych.
const DEBUG_EVERY: u32 = 4;
/// Rozmiar miniatury stanu (RGB), co 2. piksel w obu osiach.
pub const THUMB_W: usize = WIDTH / 2;
pub const THUMB_H: usize = HEIGHT / 2;

/// Wszystko, co potrzebne do zbudowania (i ponownego zbudowania przy resecie) konsoli.
pub struct Machine {
    pub rom: Vec<u8>,
    pub bios: Option<Vec<u8>>,
    pub skip_intro: bool,
    pub save_path: PathBuf,
    pub rom_path: PathBuf,
    pub cheats: Vec<Cheat>,
    /// Skrypt wciskania klawiszy (testy automatyczne); pusty w zwykłej grze.
    pub script: Vec<crate::script::Step>,
    /// Maska widocznych warstw (bity 8–12 jak w DISPCNT) – diagnostyka PPU.
    pub layers: u16,
}

impl Machine {
    pub fn build(&self, real_clock: bool) -> Gba {
        self.build_noted(real_clock).0
    }

    /// Jak [`Machine::build`], ale zwraca też komunikat, gdy zapis przyszedł w obcym formacie
    /// albo z pliku o innym rozszerzeniu niż nasze `.sav` (do pokazania użytkownikowi).
    pub fn build_noted(&self, real_clock: bool) -> (Gba, Option<String>) {
        let mut gba = Gba::new(self.rom.clone(), self.bios.clone(), self.skip_intro);
        let mut note = None;
        for path in save_candidates(&self.save_path) {
            if let Ok(bytes) = std::fs::read(&path) {
                let info = gba.load_save(&bytes);
                eprintln!("save loaded: {} ({})", path.display(), info.format.name());
                note = describe_save_load(&path, &self.save_path, &info);
                break;
            }
        }
        if real_clock {
            gba.set_rtc_clock(Box::new(local_time));
        }
        gba.set_cheats(self.cheats.clone());
        gba.set_layer_mask(self.layers);
        (gba, note)
    }

    pub fn state_path(&self, slot: u32) -> PathBuf {
        state_path(&self.rom_path, slot)
    }
}

/// Pliki, w których szukamy zapisu gry: nasze `.sav`, potem inne popularne rozszerzenia
/// (`.srm` – RetroArch, `.dsv` – DeSmuME), także pisane wielkimi literami.
pub fn save_candidates(save_path: &Path) -> Vec<PathBuf> {
    let mut out = vec![save_path.to_path_buf()];
    for ext in ["SAV", "srm", "SRM", "dsv", "DSV"] {
        let p = save_path.with_extension(ext);
        if !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

/// Komunikat dla użytkownika, jeśli zapis wczytano w nietypowy sposób; `None` dla zwykłego `.sav`.
fn describe_save_load(path: &Path, ours: &Path, info: &gba_core::cart::SaveLoad) -> Option<String> {
    use gba_core::savefile::SaveFormat;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("save");
    let mut parts = Vec::new();
    if path != ours {
        parts.push(tf("from file {0}", &[&name]));
    }
    if info.format != SaveFormat::Raw {
        parts.push(tf("format {0}", &[&info.format.name()]));
    }
    if info.kind_guessed {
        parts.push(tf(
            "save type guessed from file size: {0}",
            &[&format!("{:?}", info.kind)],
        ));
    }
    (!parts.is_empty()).then(|| tf("Save loaded ({0})", &[&parts.join(", ")]))
}

/// Kopia zapisu gry robiona przed cofnięciem wczytania stanu (`game.sav.bak`).
fn backup_path(save_path: &Path) -> PathBuf {
    let mut name = save_path.as_os_str().to_owned();
    name.push(".bak");
    PathBuf::from(name)
}

pub fn state_path(rom_path: &Path, slot: u32) -> PathBuf {
    rom_path.with_extension(format!("ss{slot}"))
}

pub fn thumb_path(rom_path: &Path, slot: u32) -> PathBuf {
    rom_path.with_extension(format!("ss{slot}.rgb"))
}

/// Stan zapisywany przy zamykaniu gry, żeby można było wrócić w to samo miejsce.
pub fn resume_path(rom_path: &Path) -> PathBuf {
    rom_path.with_extension("resume")
}

pub fn resume_thumb_path(rom_path: &Path) -> PathBuf {
    rom_path.with_extension("resume.rgb")
}

/// Krótsze sesje (ok. 10 s gry) nie nadpisują punktu powrotu – np. gra otwarta przez pomyłkę.
const RESUME_MIN_FRAMES: u32 = 600;

/// Czy zamykana sesja ma zapisać nowy punkt powrotu. Krótka robi to tylko, gdy stary i tak
/// jest już nieważny (np. tuż po kontynuacji, która przepisała zapis gry).
fn keeps_resume_point(frames: u32, old_point_usable: bool) -> bool {
    frames >= RESUME_MIN_FRAMES || (frames > 0 && !old_point_usable)
}

/// Czy jest do czego wracać: stan istnieje, a zapis gry nie jest od niego nowszy (inaczej
/// kontynuacja cofnęłaby postęp zapisany później, choćby w innym emulatorze).
pub fn resume_available(rom_path: &Path) -> bool {
    let modified = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    let Some(state) = modified(&resume_path(rom_path)) else {
        return false;
    };
    save_candidates(&rom_path.with_extension("sav"))
        .iter()
        .find_map(|p| modified(p))
        .is_none_or(|save| save <= state)
}

/// Czas lokalny dla zegara RTC kartridża (np. w Pokémonach).
pub fn local_time() -> RtcTime {
    use chrono::{Datelike, Timelike};
    let now = chrono::Local::now();
    RtcTime {
        year: (now.year() - 2000).clamp(0, 99) as u8,
        month: now.month() as u8,
        day: now.day() as u8,
        weekday: now.weekday().num_days_from_sunday() as u8,
        hour: now.hour() as u8,
        minute: now.minute() as u8,
        second: now.second() as u8,
    }
}

/// Stan współdzielony z interfejsem.
pub struct Shared {
    pub keys: AtomicU16,
    /// Przechył z klawiatury (-1000..=1000) i jasność dla czujników w kartridżu.
    pub tilt_x: AtomicI16,
    pub tilt_y: AtomicI16,
    pub light: AtomicU8,
    /// Skróty trzymane na padzie: bity jak w [`input::PAD_HOTKEYS`].
    pub pad_held: AtomicU16,
    pub paused: AtomicBool,
    /// 1 = normalna prędkość, więcej = turbo.
    pub speed: AtomicU32,
    pub rewinding: AtomicBool,
    pub muted: AtomicBool,
    /// Głośność w tysięcznych (1000 = 100%).
    pub volume_milli: AtomicU32,
    pub color: AtomicBool,
    pub blend: AtomicBool,
    pub cheats_on: AtomicBool,
    /// Czy jest co cofnąć po wczytaniu stanu.
    pub can_undo_load: AtomicBool,
    /// Okna diagnostyczne chcą świeżych danych.
    pub debug_on: AtomicBool,
    /// Maska widocznych warstw PPU (bity 8–12).
    pub layers: AtomicU16,
    /// Zmierzona liczba klatek emulacji na sekundę × 10.
    pub fps10: AtomicU32,
    /// Numer ostatniej opublikowanej klatki (UI porównuje, żeby wiedzieć, czy odświeżyć teksturę).
    pub frame_seq: AtomicU64,
    /// Ile klatek emulacji upłynęło od startu.
    pub total_frames: AtomicU64,
    /// Ile klatek jest w buforze przewijania.
    pub rewind_depth: AtomicU32,
    /// Trwa nagrywanie rozgrywki; liczniki klatek i bajtów służą do pokazania czasu i rozmiaru.
    pub recording: AtomicBool,
    pub rec_frames: AtomicU64,
    pub rec_bytes: AtomicU64,
    /// Mikrofon jest włączony (domyślnie wyłączony – dopóki użytkownik go nie włączy, nic nie przechwytujemy).
    pub mic_on: AtomicBool,
    /// Poziom sygnału z mikrofonu ×1000 (wskaźnik w interfejsie).
    pub mic_level: AtomicU32,
    /// Wzmocnienie mikrofonu w tysięcznych (1000 = 100%).
    pub mic_gain_milli: AtomicU32,
    /// Przypisanie przycisków pada (zmieniane z ustawień, czytane co klatkę przez wątek emulacji).
    pub pad_map: Mutex<crate::input::PadMap>,
    /// Ostatnio wciśnięty przycisk pada ([`input::PadButton::code`], 0 = nic) – do przypisywania w ustawieniach.
    pub pad_last: AtomicU8,
    pub frame: Mutex<Vec<u32>>,
    pub debug: Mutex<DebugData>,
    pub ctx: eframe::egui::Context,
}

#[derive(Default, Clone)]
pub struct DebugData {
    pub regs: [u32; 16],
    pub cpsr: u32,
    pub palette: Vec<u8>,
    pub vram: Vec<u8>,
    pub oam: Vec<u8>,
    pub io: Vec<u8>,
}

pub enum Cmd {
    Reset,
    SaveState(u32),
    LoadState(u32),
    /// Wróć do stanu sprzed ostatniego wczytania (np. po przypadkowym F9).
    UndoLoad,
    /// Nowa lista kodów z edytora (zastępuje poprzednią).
    SetCheats(Vec<Cheat>),
    /// Wróć do miejsca, w którym skończyła się poprzednia sesja.
    Resume,
    Screenshot(PathBuf),
    StepFrame,
    /// Zaczyna nagrywanie do pliku AVI z powiększeniem obrazu N×.
    StartRecording(PathBuf, u32),
    StopRecording,
    /// Włącza lub wyłącza mikrofon (jego dźwięk trafia tylko do nagrania).
    SetMic(bool),
    /// Czeka na drugą konsolę na tym porcie (kabel link przez TCP).
    LinkHost(u16),
    /// Łączy się z hostem pod adresem `adres[:port]`.
    LinkJoin(String),
    /// Zamyka lub anuluje połączenie.
    LinkStop,
    Quit,
}

pub enum Event {
    Started(Box<RomInfo>),
    Message(String),
    /// Slot stanu zmienił zawartość (UI odświeża miniaturę).
    SlotChanged(u32),
    SaveWritten,
    /// Nagranie zostało domknięte (także samoczynnie, np. po osiągnięciu limitu rozmiaru).
    RecordingStopped(record::Summary),
    Link(LinkEvent),
    /// Na padzie wciśnięto przycisk skrótu emulatora.
    PadShortcut(Action),
}

/// Stan kabla połączeniowego raportowany do interfejsu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkEvent {
    /// Host czeka na gościa na tym porcie.
    Listening(u16),
    Connecting(String),
    /// Połączono z (adres partnera, czy jesteśmy hostem).
    Connected(String, bool),
    /// Połączenie nie powstało albo się zerwało (powód).
    Lost(String),
    Closed,
}

pub struct EmuHandle {
    pub shared: Arc<Shared>,
    tx: Sender<Cmd>,
    pub events: Receiver<Event>,
    join: Option<JoinHandle<()>>,
    pub rom_path: PathBuf,
}

impl EmuHandle {
    pub fn spawn(
        machine: Machine,
        audio_on: bool,
        ctx: eframe::egui::Context,
        initial: &crate::config::Config,
    ) -> Self {
        let shared = Arc::new(Shared {
            keys: AtomicU16::new(0),
            tilt_x: AtomicI16::new(0),
            tilt_y: AtomicI16::new(0),
            light: AtomicU8::new(initial.light_level),
            pad_held: AtomicU16::new(0),
            paused: AtomicBool::new(false),
            speed: AtomicU32::new(1),
            rewinding: AtomicBool::new(false),
            muted: AtomicBool::new(initial.muted),
            volume_milli: AtomicU32::new((initial.volume * 1000.0) as u32),
            color: AtomicBool::new(initial.color_correction),
            blend: AtomicBool::new(initial.frame_blend),
            cheats_on: AtomicBool::new(true),
            can_undo_load: AtomicBool::new(false),
            debug_on: AtomicBool::new(false),
            layers: AtomicU16::new(machine.layers),
            fps10: AtomicU32::new(0),
            frame_seq: AtomicU64::new(0),
            total_frames: AtomicU64::new(0),
            rewind_depth: AtomicU32::new(0),
            recording: AtomicBool::new(false),
            rec_frames: AtomicU64::new(0),
            rec_bytes: AtomicU64::new(0),
            mic_on: AtomicBool::new(false),
            mic_level: AtomicU32::new(0),
            mic_gain_milli: AtomicU32::new((initial.mic_gain * 1000.0) as u32),
            pad_map: Mutex::new(initial.pad.clone()),
            pad_last: AtomicU8::new(0),
            frame: Mutex::new(vec![0; WIDTH * HEIGHT]),
            debug: Mutex::new(DebugData::default()),
            ctx,
        });
        let (tx, rx) = mpsc::channel();
        let (etx, erx) = mpsc::channel();
        let rom_path = machine.rom_path.clone();
        let sh = shared.clone();
        let join = std::thread::Builder::new()
            .name("kvarz-emu".into())
            .spawn(move || emulation_loop(machine, audio_on, sh, rx, etx))
            .ok();
        Self {
            shared,
            tx,
            events: erx,
            join,
            rom_path,
        }
    }

    pub fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(cmd);
    }
}

impl Drop for EmuHandle {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::Quit);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

struct Notifier {
    tx: Sender<Event>,
    ctx: eframe::egui::Context,
}

impl Notifier {
    fn msg(&self, text: impl Into<String>) {
        let text = text.into();
        eprintln!("{text}");
        let _ = self.tx.send(Event::Message(text));
        self.ctx.request_repaint();
    }

    fn event(&self, e: Event) {
        let _ = self.tx.send(e);
        self.ctx.request_repaint();
    }
}

/// Zamyka połączenie i anuluje oczekujące; konsola wraca do trybu „samotnej”.
fn close_link(
    link: &mut Option<link::Link>,
    pending: &mut Option<link::Pending>,
    gba: &mut gba_core::Gba,
) {
    *link = None;
    *pending = None;
    gba.bus.link_enable(false);
}

/// Podpina rdzeń pod kabel (albo go odpina): włącza łącze i ustawia rolę – host jest „rodzicem”,
/// klient „dzieckiem” (gry czytają to z bitu SI w SIOCNT).
fn apply_link(gba: &mut gba_core::Gba, link: Option<&link::Link>) {
    gba.bus.link_enable(link.is_some());
    gba.bus.link_set_child(link.is_some_and(|l| !l.is_host));
}

fn emulation_loop(
    mut machine: Machine,
    audio_on: bool,
    sh: Arc<Shared>,
    rx: Receiver<Cmd>,
    etx: Sender<Event>,
) {
    let note = Notifier {
        tx: etx,
        ctx: sh.ctx.clone(),
    };
    let audio = if audio_on {
        audio::AudioOut::new()
    } else {
        None
    };
    if audio_on && audio.is_none() {
        note.msg(t("No audio device – playing without sound"));
    }
    let (mut gba, save_note) = machine.build_noted(true);
    note.event(Event::Started(Box::new(gba.rom_info())));
    if let Some(text) = save_note {
        note.msg(text);
    }
    let mut pads = input::Pads::new();
    let mut link: Option<link::Link> = None;
    let mut link_pending: Option<link::Pending> = None;
    let correction = video::ColorCorrection::new();
    let mut rewind = Rewind::new(REWIND_DEPTH);
    // Migawka sprzed ostatniego wczytania stanu; zapis gry z tamtej chwili wraca razem z nią.
    let mut undo_load: Option<Vec<u8>> = None;

    let mut samples = Vec::new();
    let mut recorder: Option<Recorder> = None;
    let mut rec_audio: Vec<f32> = Vec::new();
    let mut mic: Option<Mic> = None;
    let mut mic_chunk: Vec<f32> = Vec::new();
    let mut pending_save: Option<(Vec<u8>, Instant)> = None;
    let mut frame_no = 0u32;
    let mut screenshot_n = 0;
    let mut prev_frame = vec![0u32; WIDTH * HEIGHT];
    let mut blended = vec![0u32; WIDTH * HEIGHT];
    let mut display = vec![0u32; WIDTH * HEIGHT];
    let mut cheats_applied = true;
    let (mut fps_count, mut fps_since) = (0u32, Instant::now());
    let mut next_frame = Instant::now();
    let pacing_log = std::env::var_os("KVARZ_PACING_LOG").is_some();
    let (mut periods, mut last_publish) = (Vec::<u32>::new(), Instant::now());

    'main: loop {
        // --- polecenia ---
        // Zdarzenia pada przetwarzamy zawsze (także na pauzie), żeby ustawienia widziały wciśnięty przycisk.
        if let Some(b) = pads.poll() {
            sh.pad_last.store(b.code(), Relaxed);
        }
        let held = sh.pad_map.lock().map_or(0, |m| pads.hotkeys(&m));
        let before = sh.pad_held.swap(held, Relaxed);
        if held != before {
            for (i, action) in input::PAD_HOTKEYS.iter().enumerate() {
                if held & !before & (1 << i) != 0 {
                    note.event(Event::PadShortcut(*action));
                }
            }
            // Na pauzie interfejs sam się nie odświeża, a ma zobaczyć zmianę.
            sh.ctx.request_repaint();
        }
        let mut step_once = false;
        while let Ok(cmd) = rx.try_recv() {
            match cmd {
                Cmd::Quit => break 'main,
                Cmd::StepFrame => step_once = true,
                Cmd::StartRecording(path, scale) => {
                    if recorder.is_none() {
                        match Recorder::start(&path, scale) {
                            Ok(r) => {
                                recorder = Some(r);
                                sh.recording.store(true, Relaxed);
                                note.msg(tf("Recording: {0}", &[&path.display()]));
                            }
                            Err(e) => note.msg(tf("Can't start recording: {0}", &[&e])),
                        }
                    }
                }
                Cmd::StopRecording => finish_recording(&mut recorder, &sh, &note),
                Cmd::SetMic(true) => {
                    if mic.is_none() {
                        match Mic::open(record::AUDIO_RATE) {
                            Ok(m) => {
                                note.msg(tf(
                                    "Microphone on: {0} ({1} Hz)",
                                    &[&m.device_name, &m.device_rate()],
                                ));
                                mic = Some(m);
                                sh.mic_on.store(true, Relaxed);
                            }
                            Err(e) => note.msg(tf("Microphone: {0}", &[&e])),
                        }
                    }
                }
                Cmd::SetMic(false) => {
                    if mic.take().is_some() {
                        sh.mic_on.store(false, Relaxed);
                        sh.mic_level.store(0, Relaxed);
                        note.msg(t("Microphone muted"));
                    }
                }
                Cmd::LinkHost(port) => {
                    close_link(&mut link, &mut link_pending, &mut gba);
                    match link::host(port) {
                        Ok(p) => {
                            note.event(Event::Link(LinkEvent::Listening(p.port)));
                            link_pending = Some(p);
                        }
                        Err(e) => note.event(Event::Link(LinkEvent::Lost(e.to_string()))),
                    }
                }
                Cmd::LinkJoin(addr) => {
                    close_link(&mut link, &mut link_pending, &mut gba);
                    note.event(Event::Link(LinkEvent::Connecting(link::normalize_addr(
                        &addr,
                    ))));
                    link_pending = Some(link::join(&addr));
                }
                Cmd::LinkStop => {
                    close_link(&mut link, &mut link_pending, &mut gba);
                    note.event(Event::Link(LinkEvent::Closed));
                }
                Cmd::Reset => {
                    store_save(&mut gba, &mut pending_save, &machine.save_path, &note, true);
                    let (new_gba, save_note) = machine.build_noted(true);
                    gba = new_gba;
                    apply_link(&mut gba, link.as_ref());
                    if let Some(text) = save_note {
                        note.msg(text);
                    }
                    cheats_applied = true;
                    rewind.clear();
                    undo_load = None;
                    sh.can_undo_load.store(false, Relaxed);
                    note.msg(t("Reset"));
                }
                Cmd::SaveState(slot) => {
                    let ok = std::fs::write(machine.state_path(slot), gba.save_state()).is_ok();
                    let _ = std::fs::write(
                        thumb_path(&machine.rom_path, slot),
                        thumbnail(gba.framebuffer()),
                    );
                    note.msg(if ok {
                        tf("State saved to slot {0}", &[&slot])
                    } else {
                        t("Failed to save the state").to_owned()
                    });
                    note.event(Event::SlotChanged(slot));
                }
                Cmd::UndoLoad => {
                    if let Some(before) = undo_load.take() {
                        // Gra mogła zapisać postęp już po wczytaniu, a cofnięcie nadpisze
                        // `.sav` – dlatego najpierw odkładamy jego kopię.
                        store_save(
                            &mut gba,
                            &mut pending_save,
                            &machine.save_path,
                            &note,
                            false,
                        );
                        let _ = std::fs::copy(&machine.save_path, backup_path(&machine.save_path));
                        if gba.restore(&before) {
                            sh.can_undo_load.store(false, Relaxed);
                            rewind.clear();
                            apply_link(&mut gba, link.as_ref());
                            note.msg(t("State load undone"));
                        }
                    }
                }
                Cmd::SetCheats(list) => {
                    machine.cheats = list;
                    cheats_applied = true;
                    gba.set_cheats(machine.cheats.clone());
                }
                Cmd::Resume => {
                    let before = gba.snapshot();
                    let loaded = std::fs::read(resume_path(&machine.rom_path))
                        .map_err(|e| e.to_string())
                        .and_then(|bytes| gba.load_state(&bytes));
                    match loaded {
                        Ok(()) => {
                            rewind.clear();
                            apply_link(&mut gba, link.as_ref());
                            undo_load = Some(before);
                            sh.can_undo_load.store(true, Relaxed);
                            note.msg(t("Continued where you left off"));
                        }
                        Err(e) => note.msg(tf("Couldn't load the state: {0}", &[&e])),
                    }
                }
                Cmd::LoadState(slot) => match std::fs::read(machine.state_path(slot)) {
                    Ok(bytes) => match (gba.snapshot(), gba.load_state(&bytes)) {
                        (before, Ok(())) => {
                            undo_load = Some(before);
                            sh.can_undo_load.store(true, Relaxed);
                            rewind.clear();
                            apply_link(&mut gba, link.as_ref());
                            note.msg(tf("State loaded from slot {0}", &[&slot]));
                        }
                        (_, Err(e)) => note.msg(tf("Couldn't load the state: {0}", &[&e])),
                    },
                    Err(_) => note.msg(tf("Slot {0} is empty", &[&slot])),
                },
                Cmd::Screenshot(dir) => {
                    screenshot_n += 1;
                    let path = dir.join(format!(
                        "kvarz-{}-{screenshot_n:03}.png",
                        chrono::Local::now().format("%Y%m%d-%H%M%S")
                    ));
                    let data = png::encode(gba.framebuffer(), WIDTH, HEIGHT, 2);
                    match std::fs::write(&path, data) {
                        Ok(()) => note.msg(tf("Screenshot: {0}", &[&path.display()])),
                        Err(e) => note.msg(tf("Couldn't save the screenshot: {0}", &[&e])),
                    }
                }
            }
        }
        gba.set_layer_mask(sh.layers.load(Relaxed));
        let cheats_on = sh.cheats_on.load(Relaxed);
        if cheats_on != cheats_applied {
            gba.set_cheats(if cheats_on {
                machine.cheats.clone()
            } else {
                Vec::new()
            });
            cheats_applied = cheats_on;
        }

        // --- emulacja jednej „porcji” ---
        let paused = sh.paused.load(Relaxed);
        if let Some(p) = &link_pending {
            match p.result.try_recv() {
                Ok(Ok(l)) => {
                    apply_link(&mut gba, Some(&l));
                    note.event(Event::Link(LinkEvent::Connected(
                        l.peer.to_string(),
                        l.is_host,
                    )));
                    link = Some(l);
                    link_pending = None;
                }
                Ok(Err(e)) => {
                    note.event(Event::Link(LinkEvent::Lost(e.to_string())));
                    link_pending = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => link_pending = None,
            }
        }
        // Z kablem obie konsole idą w lockstepie: bez turbo i przewijania.
        let linked = link.is_some();
        let speed = if linked { 1 } else { sh.speed.load(Relaxed) }; // 0 = bez limitu
        let turbo = speed != 1;
        let rewinding = !linked && sh.rewinding.load(Relaxed) && !rewind.is_empty();
        let mut emulated = 0;
        if rewinding {
            if let Some(state) = rewind.pop() {
                gba.restore(&state);
                gba.run_frame(); // bufor obrazu nie należy do stanu – jedna klatka odświeża ekran
                emulated = 1;
            }
        } else if !paused || step_once {
            let pads_keys = sh.pad_map.lock().map_or(0, |m| pads.read(&m));
            // Klawiatura ma pierwszeństwo przed gałką.
            let (stick_x, stick_y) = pads.tilt();
            let pick = |keys: i16, stick: i16| if keys != 0 { keys } else { stick };
            let tilt_x = pick(sh.tilt_x.load(Relaxed), stick_x);
            gba.set_sensors(SensorInput {
                rotation: tilt_x,
                tilt_x,
                tilt_y: pick(sh.tilt_y.load(Relaxed), stick_y),
                light: sh.light.load(Relaxed),
            });
            gba.set_keys(
                sh.keys.load(Relaxed)
                    | pads_keys
                    | crate::script::keys_at(&machine.script, frame_no),
            );
            // Turbo: kilka klatek na jeden obraz; bez limitu liczymy tyle, ile zmieści się w ~12 ms.
            let want = if paused { 1 } else { speed };
            let started = Instant::now();
            let mut n = 0;
            let mut link_lost: Option<String> = None;
            loop {
                n += 1;
                let last = if want == UNCAPPED {
                    started.elapsed() > Duration::from_millis(12) || n >= 64
                } else {
                    n >= want.max(1)
                };
                // Obraz liczymy tylko dla ostatniej klatki porcji (reszta jest i tak niewidoczna).
                gba.set_skip_render(!last);
                gba.run_frame();
                if let Some(l) = &mut link {
                    let out = link::collect(&mut gba.bus);
                    match l.exchange(&out) {
                        Ok(peer) => link::resolve(&mut gba.bus, out.started, &peer, l.is_host),
                        Err(e) => {
                            link_lost = Some(e.to_string());
                        }
                    }
                }
                if let Some(reason) = link_lost.take() {
                    close_link(&mut link, &mut link_pending, &mut gba);
                    note.event(Event::Link(LinkEvent::Lost(reason)));
                }
                frame_no = frame_no.wrapping_add(1);
                if frame_no.is_multiple_of(REWIND_EVERY) {
                    rewind.push(gba.snapshot());
                }
                if last {
                    break;
                }
            }
            gba.set_skip_render(false);
            emulated = n;
        }
        pads.set_rumble(emulated > 0 && gba.rumble_active());
        fps_count += emulated;
        sh.total_frames.fetch_add(emulated as u64, Relaxed);
        sh.rewind_depth.store(rewind.len() as u32, Relaxed);

        // --- dźwięk i tempo ---
        samples.clear();
        gba.drain_audio(&mut samples);
        // Nagrywamy tylko przy normalnej prędkości – w turbo, pauzie i przewijaniu obraz i dźwięk
        // rozjechałyby się z czasem rzeczywistym. Dźwięk bierzemy sprzed regulacji głośności.
        mic_chunk.clear();
        if let Some(m) = &mut mic {
            m.take_into(&mut mic_chunk);
            let gain = sh.mic_gain_milli.load(Relaxed) as f32 / 1000.0;
            mic_chunk.iter_mut().for_each(|s| *s *= gain);
            sh.mic_level.store((m.level() * 1000.0) as u32, Relaxed);
        }
        let real_time = emulated == 1 && !turbo && !rewinding && !paused;
        if recorder.is_some() && real_time {
            rec_audio.extend_from_slice(&samples);
        }
        let muted = sh.muted.load(Relaxed);
        if let Some(a) = &audio {
            if emulated == 1 && !turbo && !rewinding && !muted {
                let volume = sh.volume_milli.load(Relaxed) as f32 / 1000.0;
                samples.iter_mut().for_each(|s| *s *= volume);
                a.push(&samples);
                a.trim(TARGET_QUEUE * 6);
            } else {
                a.clear();
            }
        }
        // Tempo wyznacza dokładny zegar (59,73 Hz × mnożnik), a nie karta dźwiękowa: jej zegar
        // potrafi odbiegać od deklarowanego, co spowalniałoby grę. Kolejką audio zarządza regulator
        // częstotliwości po stronie urządzenia (patrz `audio.rs`).
        if speed == UNCAPPED && !paused {
            next_frame = Instant::now();
        } else {
            // Porcja turbo ma `speed` klatek emulacji, a pokazujemy ją jako jeden obraz – więc
            // trwa dokładnie jeden okres odświeżania (dawniej mnożyliśmy go przez `speed`, co
            // dawało prędkość 1× niezależnie od ustawienia).
            next_frame += FRAME_TIME;
            let now = Instant::now();
            if next_frame > now {
                wait_until(next_frame);
            } else if now - next_frame > Duration::from_millis(100) {
                next_frame = now; // długie opóźnienie (np. zawieszone okno): nie próbujemy nadrabiać
            }
        }

        // --- obraz ---
        let raw = gba.framebuffer();
        let shown: &[u32] = if sh.blend.load(Relaxed) {
            video::blend(&prev_frame, raw, &mut blended);
            &blended
        } else {
            raw
        };
        if sh.color.load(Relaxed) {
            correction.apply(shown, &mut display);
        } else {
            display.copy_from_slice(shown);
        }
        prev_frame.copy_from_slice(raw);
        if let Some(r) = &recorder
            && real_time
        {
            if r.push(&display, &rec_audio, &mic_chunk) {
                sh.rec_frames.store(r.frames(), Relaxed);
                sh.rec_bytes.store(r.bytes(), Relaxed);
            } else {
                finish_recording(&mut recorder, &sh, &note);
            }
        }
        rec_audio.clear();
        if let Ok(mut f) = sh.frame.lock() {
            f.copy_from_slice(&display);
        }
        sh.frame_seq.fetch_add(1, Relaxed);
        if pacing_log {
            let now = Instant::now();
            periods.push(now.duration_since(last_publish).as_micros() as u32);
            last_publish = now;
            if periods.len() >= 300 {
                periods.sort_unstable();
                eprintln!(
                    "frame period (µs): min {} p50 {} p95 {} p99 {} max {} | audio: {} device frames, {} Hz, queue {} frames | emulation {:.0} fps",
                    periods[0],
                    periods[periods.len() / 2],
                    periods[periods.len() * 95 / 100],
                    periods[periods.len() * 99 / 100],
                    periods[periods.len() - 1],
                    audio.as_ref().map_or(0, |a| a.device_frames()),
                    audio.as_ref().map_or(0, |a| a.device_rate),
                    audio.as_ref().map_or(0, |a| a.queued_frames()),
                    sh.fps10.load(Relaxed) as f32 / 10.0
                );
                periods.clear();
            }
        }
        if sh.debug_on.load(Relaxed) && frame_no.is_multiple_of(DEBUG_EVERY) {
            publish_debug(&gba, &sh);
        }
        sh.ctx.request_repaint();

        if fps_since.elapsed() >= Duration::from_millis(500) {
            let fps = fps_count as f32 / fps_since.elapsed().as_secs_f32();
            sh.fps10.store((fps * 10.0) as u32, Relaxed);
            fps_count = 0;
            fps_since = Instant::now();
        }

        // Zapis na dysk z opóźnieniem 0,5 s od ostatniej zmiany (gra często zapisuje wielokrotnie).
        if let Some(save) = gba.take_save_if_dirty() {
            pending_save = Some((save, Instant::now()));
        }
        if pending_save
            .as_ref()
            .is_some_and(|(_, t)| t.elapsed() > Duration::from_millis(500))
        {
            flush_save(&mut pending_save, &machine.save_path, &note);
        }
    }
    finish_recording(&mut recorder, &sh, &note);
    store_save(
        &mut gba,
        &mut pending_save,
        &machine.save_path,
        &note,
        false,
    );
    // Po zapisie gry, żeby stan był od niego młodszy.
    if keeps_resume_point(frame_no, resume_available(&machine.rom_path)) {
        let _ = std::fs::write(
            resume_thumb_path(&machine.rom_path),
            thumbnail(gba.framebuffer()),
        );
        let _ = std::fs::write(resume_path(&machine.rom_path), gba.save_state());
    }
}

/// Domyka nagranie (jeśli trwa), zapisuje plik i powiadamia interfejs.
fn finish_recording(recorder: &mut Option<Recorder>, sh: &Shared, note: &Notifier) {
    let Some(r) = recorder.take() else { return };
    sh.recording.store(false, Relaxed);
    match r.finish() {
        Ok(summary) => {
            note.msg(tf(
                "Recording saved: {0} ({1} s, {2} frames, {3} MB)",
                &[
                    &summary.path.display(),
                    &format!("{:.1}", summary.seconds),
                    &summary.frames,
                    &format!("{:.1}", summary.bytes as f32 / 1e6),
                ],
            ));
            note.event(Event::RecordingStopped(summary));
        }
        Err(e) => note.msg(tf("Recording error: {0}", &[&e])),
    }
}

/// Czeka do wskazanej chwili: usypia wątek na większość czasu, a ostatnią milisekundę czeka
/// aktywnie, bo `sleep` na Windows bywa niedokładny o ułamek milisekundy.
fn wait_until(deadline: Instant) {
    const SPIN: Duration = Duration::from_micros(1200);
    loop {
        let now = Instant::now();
        if now >= deadline {
            return;
        }
        let left = deadline - now;
        if left > SPIN {
            std::thread::sleep(left - SPIN);
        } else {
            std::hint::spin_loop();
        }
    }
}

fn publish_debug(gba: &Gba, sh: &Shared) {
    let Ok(mut d) = sh.debug.lock() else { return };
    for (i, r) in d.regs.iter_mut().enumerate() {
        *r = gba.cpu.regs.get(i);
    }
    d.cpsr = gba.cpu.regs.cpsr().bits();
    let v = gba.video_memory();
    d.palette.clear();
    d.palette.extend_from_slice(v.palette);
    d.vram.clear();
    d.vram.extend_from_slice(v.vram);
    d.oam.clear();
    d.oam.extend_from_slice(v.oam);
    d.io.clear();
    d.io.extend_from_slice(v.io);
}

/// Miniatura 120×80 (RGB) – co drugi piksel w obu osiach.
fn thumbnail(fb: &[u32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(THUMB_W * THUMB_H * 3);
    for y in 0..THUMB_H {
        for x in 0..THUMB_W {
            let p = fb[(y * 2) * WIDTH + x * 2];
            out.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, p as u8]);
        }
    }
    out
}

fn store_save(
    gba: &mut Gba,
    pending: &mut Option<(Vec<u8>, Instant)>,
    path: &Path,
    note: &Notifier,
    announce: bool,
) {
    if let Some(save) = gba.take_save_if_dirty() {
        *pending = Some((save, Instant::now()));
    }
    if announce || pending.is_some() {
        flush_save(pending, path, note);
    }
}

fn flush_save(pending: &mut Option<(Vec<u8>, Instant)>, path: &Path, note: &Notifier) {
    if let Some((data, _)) = pending.take() {
        match std::fs::write(path, data) {
            Ok(()) => {
                eprintln!("saved: {}", path.display());
                note.event(Event::SaveWritten);
            }
            Err(e) => note.msg(tf("Couldn't write {0}: {1}", &[&path.display(), &e])),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumbnail_has_expected_size_and_channel_order() {
        let mut fb = vec![0u32; WIDTH * HEIGHT];
        fb[0] = 0x0012_3456;
        let t = thumbnail(&fb);
        assert_eq!(t.len(), THUMB_W * THUMB_H * 3);
        assert_eq!(&t[..3], &[0x12, 0x34, 0x56]);
    }

    #[test]
    fn resume_is_offered_only_while_the_save_is_not_newer() {
        let dir = std::env::temp_dir().join(format!("kvarz-resume-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let rom = dir.join("game.gba");
        let at = |path: &Path, seconds: u64| {
            std::fs::write(path, b"x").unwrap();
            let time = std::time::UNIX_EPOCH + Duration::from_secs(seconds);
            std::fs::File::options()
                .write(true)
                .open(path)
                .and_then(|f| f.set_modified(time))
                .unwrap();
        };
        assert!(!resume_available(&rom), "nie ma stanu");
        at(&resume_path(&rom), 1000);
        assert!(resume_available(&rom), "gra bez zapisu");
        at(&dir.join("game.sav"), 900);
        assert!(resume_available(&rom));
        at(&dir.join("game.sav"), 2000);
        assert!(!resume_available(&rom), "zapis nowszy niż stan");
        assert!(keeps_resume_point(1, false), "nie ma czego stracić");
        assert!(
            !keeps_resume_point(1, true),
            "krótka sesja chroni stary punkt"
        );
        assert!(keeps_resume_point(RESUME_MIN_FRAMES, true));
        assert!(!keeps_resume_point(0, false));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn save_is_searched_under_other_emulator_extensions() {
        let c = save_candidates(Path::new("gry/zelda.sav"));
        assert_eq!(
            c[0],
            PathBuf::from("gry/zelda.sav"),
            "our own file takes precedence"
        );
        assert!(c.contains(&PathBuf::from("gry/zelda.srm")));
        assert!(c.contains(&PathBuf::from("gry/zelda.dsv")));
    }

    #[test]
    fn foreign_save_formats_are_announced_but_plain_sav_is_silent() {
        use gba_core::cart::{SaveKind, SaveLoad};
        use gba_core::savefile::SaveFormat;
        let ours = Path::new("zelda.sav");
        let plain = SaveLoad {
            format: SaveFormat::Raw,
            kind: SaveKind::Sram,
            kind_guessed: false,
        };
        assert_eq!(describe_save_load(ours, ours, &plain), None);
        let nocash = SaveLoad {
            format: SaveFormat::NoCash,
            kind: SaveKind::Flash128,
            kind_guessed: true,
        };
        let text = describe_save_load(Path::new("zelda.srm"), ours, &nocash).expect("komunikat");
        assert!(
            text.contains("zelda.srm") && text.contains("No$GBA") && text.contains("Flash128"),
            "{text}"
        );
    }

    /// ROM, który w kółko przepisuje rejestr przycisków do pierwszego bajtu SRAM.
    fn keys_to_sram_rom() -> Vec<u8> {
        let code: [u32; 6] = [
            0xE3A0_0404, // mov r0, #0x04000000
            0xE3A0_240E, // mov r2, #0x0E000000
            0xE280_0E13, // add r0, r0, #0x130
            0xE1D0_10B0, // ldrh r1, [r0]
            0xE5C2_1000, // strb r1, [r2]
            0xEAFF_FFFC, // b do ldrh
        ];
        let mut rom: Vec<u8> = code.iter().flat_map(|w| w.to_le_bytes()).collect();
        rom.resize(0x100, 0);
        rom.extend_from_slice(b"SRAM_V113");
        rom.resize(0x200, 0);
        rom
    }

    fn wait_for(what: &str, mut ready: impl FnMut() -> bool) {
        let start = Instant::now();
        while !ready() {
            assert!(start.elapsed() < Duration::from_secs(30), "{what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn undoing_a_state_load_brings_the_save_back_and_keeps_a_copy() {
        let dir = std::env::temp_dir().join(format!("kvarz-undo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let save_path = dir.join("game.sav");
        let machine = Machine {
            rom: keys_to_sram_rom(),
            bios: None,
            skip_intro: true,
            save_path: save_path.clone(),
            rom_path: dir.join("game.gba"),
            cheats: Vec::new(),
            script: Vec::new(),
            layers: 0x1F00,
        };
        let config = crate::config::Config {
            muted: true,
            ..Default::default()
        };
        let emu = EmuHandle::spawn(machine, false, eframe::egui::Context::default(), &config);
        let first_byte = |path: &Path| std::fs::read(path).ok().map(|b| b[0]);
        // Stan rejestru przycisków: bit skasowany = wciśnięty (A to bit 0, B to bit 1).
        let (a, b) = (0xFE, 0xFD);

        emu.shared.keys.store(1, Relaxed);
        wait_for("zapis z A", || first_byte(&save_path) == Some(a));
        emu.send(Cmd::SaveState(1));
        wait_for("plik stanu", || {
            std::fs::metadata(dir.join("game.ss1")).is_ok_and(|m| m.len() > 0)
        });
        emu.shared.keys.store(2, Relaxed);
        wait_for("zapis z B", || first_byte(&save_path) == Some(b));
        assert!(!emu.shared.can_undo_load.load(Relaxed));

        // Na pauzie, żeby gra nie nadpisała od razu tego, co przyniósł stan.
        emu.shared.paused.store(true, Relaxed);
        emu.send(Cmd::LoadState(1));
        wait_for("zapis ze stanu", || first_byte(&save_path) == Some(a));
        assert!(emu.shared.can_undo_load.load(Relaxed));

        emu.send(Cmd::UndoLoad);
        wait_for("zapis po cofnięciu", || first_byte(&save_path) == Some(b));
        assert_eq!(first_byte(&backup_path(&save_path)), Some(a), "kopia");
        assert!(!emu.shared.can_undo_load.load(Relaxed));

        drop(emu);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn state_and_thumb_paths_sit_next_to_the_rom() {
        let rom = Path::new("gry/zelda.gba");
        assert_eq!(state_path(rom, 3), PathBuf::from("gry/zelda.ss3"));
        assert_eq!(thumb_path(rom, 3), PathBuf::from("gry/zelda.ss3.rgb"));
    }
}
