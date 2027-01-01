//! Emulation thread: its own clock (sound card or timer), rewinding, states, saving to disk.
//!
//! The user interface talks to the thread through [`Shared`] (atomic flags and the last frame)
//! and the command queue [`Cmd`]; the thread answers with [`Event`] events.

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
use crate::link;
use crate::mic::Mic;
use crate::record::{self, Recorder};
use crate::{audio, input, png, video};

/// Every how many emulated frames a rewind point is stored and how many we keep (~40 s of play).
const REWIND_EVERY: u32 = 2;
const REWIND_DEPTH: usize = 1200;
/// The audio delay we aim for: about 50 ms.
const TARGET_QUEUE: usize = audio::TARGET_QUEUE_FRAMES;
/// The value of `speed` that means turbo without a limit (as fast as possible).
pub const UNCAPPED: u32 = 0;
const FRAME_TIME: Duration = Duration::from_nanos(16_742_706); // 1e9 * 280896 / 16777216
/// Every how many frames the data of the diagnostic windows is refreshed.
const DEBUG_EVERY: u32 = 4;
/// Size of a state thumbnail (RGB), every 2nd pixel on both axes.
pub const THUMB_W: usize = WIDTH / 2;
pub const THUMB_H: usize = HEIGHT / 2;

/// Everything needed to build (and rebuild on reset) a console.
pub struct Machine {
    pub rom: Vec<u8>,
    pub bios: Option<Vec<u8>>,
    pub skip_intro: bool,
    pub save_path: PathBuf,
    pub rom_path: PathBuf,
    pub cheats: Vec<Cheat>,
    /// Key press script (automated tests); empty in normal play.
    pub script: Vec<crate::script::Step>,
    /// Mask of visible layers (bits 8–12 as in DISPCNT): PPU diagnostics.
    pub layers: u16,
}

impl Machine {
    pub fn build(&self, real_clock: bool) -> Gba {
        self.build_noted(real_clock).0
    }

    /// Like [`Machine::build`], but also returns a message when the save came in a foreign format
    /// or from a file with an extension other than our `.sav` (to show to the user).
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

/// Files in which we look for the game's save: our `.sav`, then other popular extensions
/// (`.srm` for RetroArch, `.dsv` for DeSmuME), also written in capitals.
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

/// Message for the user if the save was loaded in an unusual way; `None` for a plain `.sav`.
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

/// Copy of the game save made before undoing the load of a state (`game.sav.bak`).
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

/// State saved when a game is closed, to make it possible to return to the same place.
pub fn resume_path(rom_path: &Path) -> PathBuf {
    rom_path.with_extension("resume")
}

pub fn resume_thumb_path(rom_path: &Path) -> PathBuf {
    rom_path.with_extension("resume.rgb")
}

/// Shorter sessions (about 10 s of play) do not overwrite the resume point, e.g. a game opened by mistake.
const RESUME_MIN_FRAMES: u32 = 600;

/// Whether the session being closed should save a new resume point. A short one does so only when the old one
/// is no longer valid anyway (e.g. right after resuming, which rewrote the game save).
fn keeps_resume_point(frames: u32, old_point_usable: bool) -> bool {
    frames >= RESUME_MIN_FRAMES || (frames > 0 && !old_point_usable)
}

/// Whether there is something to return to: the state exists and the game save is not newer (otherwise
/// resuming would undo progress saved later, for example in another emulator).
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

/// Local time for the cartridge RTC (e.g. in Pokémon games).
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

/// State shared with the interface.
pub struct Shared {
    pub keys: AtomicU16,
    /// Tilt from the keyboard (-1000..=1000) and brightness for the sensors in the cartridge.
    pub tilt_x: AtomicI16,
    pub tilt_y: AtomicI16,
    pub light: AtomicU8,
    /// Shortcuts held on the gamepad: bits as in [`input::PAD_HOTKEYS`].
    pub pad_held: AtomicU16,
    pub paused: AtomicBool,
    /// 1 = normal speed, more = turbo.
    pub speed: AtomicU32,
    pub rewinding: AtomicBool,
    pub muted: AtomicBool,
    /// Volume in thousandths (1000 = 100%).
    pub volume_milli: AtomicU32,
    pub color: AtomicBool,
    pub blend: AtomicBool,
    pub cheats_on: AtomicBool,
    /// Whether there is something to undo after loading a state.
    pub can_undo_load: AtomicBool,
    /// The diagnostic windows want fresh data.
    pub debug_on: AtomicBool,
    /// Mask of visible PPU layers (bits 8–12).
    pub layers: AtomicU16,
    /// Measured number of emulated frames per second × 10.
    pub fps10: AtomicU32,
    /// Number of the last published frame (the UI compares it to know whether to refresh the texture).
    pub frame_seq: AtomicU64,
    /// How many frames have been emulated since the start.
    pub total_frames: AtomicU64,
    /// How many frames are in the rewind buffer.
    pub rewind_depth: AtomicU32,
    /// Gameplay is being recorded; the frame and byte counters serve to show the time and size.
    pub recording: AtomicBool,
    pub rec_frames: AtomicU64,
    pub rec_bytes: AtomicU64,
    /// The microphone is on (off by default: until the user turns it on, we capture nothing).
    pub mic_on: AtomicBool,
    /// Microphone signal level ×1000 (the indicator in the interface).
    pub mic_level: AtomicU32,
    /// Microphone gain in thousandths (1000 = 100%).
    pub mic_gain_milli: AtomicU32,
    /// Gamepad button assignment (changed in the settings, read every frame by the emulation thread).
    pub pad_map: Mutex<crate::input::PadMap>,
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
    /// Go back to the state before the last load (e.g. after pressing F9 by accident).
    UndoLoad,
    /// New list of codes from the editor (replaces the previous one).
    SetCheats(Vec<Cheat>),
    /// Return to where the previous session ended.
    Resume,
    Screenshot(PathBuf),
    StepFrame,
    /// Starts recording to an AVI file with the picture magnified N×.
    StartRecording(PathBuf, u32),
    StopRecording,
    /// Turns the microphone on or off (its sound goes only to the recording).
    SetMic(bool),
    /// Waits for the other console on this port (link cable over TCP).
    LinkHost(u16),
    /// Connects to a host at `address[:port]`.
    LinkJoin(String),
    /// Closes or cancels the connection.
    LinkStop,
    Quit,
}

pub enum Event {
    Started(Box<RomInfo>),
    Message(String),
    /// A state slot has changed its contents (the UI refreshes the thumbnail).
    SlotChanged(u32),
    SaveWritten,
    /// The recording has been closed (also by itself, e.g. after reaching the size limit).
    RecordingStopped(record::Summary),
    Link(LinkEvent),
    /// A button was pressed on the gamepad (the interface decides: assignment or shortcut).
    PadPressed(input::PadButton),
}

/// State of the link cable reported to the interface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkEvent {
    /// The host waits for a guest on this port.
    Listening(u16),
    Connecting(String),
    /// Connected to (the partner's address, whether we are the host).
    Connected(String, bool),
    /// The connection was not made or broke (reason).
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

/// Closes the connection and cancels a pending one; the console goes back to "lone" mode.
fn close_link(
    link: &mut Option<link::Link>,
    pending: &mut Option<link::Pending>,
    gba: &mut gba_core::Gba,
) {
    *link = None;
    *pending = None;
    gba.bus.link_enable(false);
}

/// Plugs the core into the cable (or unplugs it): turns the link on and sets the role, where the host is the
/// parent and the client the child (games read it from the SI bit in SIOCNT).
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
    // Snapshot from before the last state load; the game save from that moment comes back with it.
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
        // --- commands ---
        // Gamepad events are always processed (also when paused), so that the settings see a pressed button.
        for b in pads.poll() {
            note.event(Event::PadPressed(b));
        }
        let held = sh.pad_map.lock().map_or(0, |m| pads.hotkeys(&m));
        if sh.pad_held.swap(held, Relaxed) != held {
            // When paused the interface does not refresh by itself, and it has to see the change.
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
                        // The game may have saved progress after the load, and undoing will overwrite
                        // the `.sav`, so we first put a copy of it aside.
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

        // --- emulating one batch ---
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
        // With the cable both consoles run in lockstep: no turbo and no rewinding.
        let linked = link.is_some();
        let speed = if linked { 1 } else { sh.speed.load(Relaxed) }; // 0 = no limit
        let turbo = speed != 1;
        let rewinding = !linked && sh.rewinding.load(Relaxed) && !rewind.is_empty();
        let mut emulated = 0;
        if rewinding {
            if let Some(state) = rewind.pop() {
                gba.restore(&state);
                gba.run_frame(); // the picture buffer is not part of the state; one frame refreshes the screen
                emulated = 1;
            }
        } else if !paused || step_once {
            let pads_keys = sh.pad_map.lock().map_or(0, |m| pads.read(&m));
            // The keyboard takes precedence over the stick.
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
            // Turbo: several frames per picture; without a limit we compute as many as fit in ~12 ms.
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
                // The picture is computed only for the last frame of the batch (the others are not visible anyway).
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

        // --- sound and pace ---
        samples.clear();
        gba.drain_audio(&mut samples);
        // We record only at normal speed: in turbo, pause and rewind the picture and sound
        // would drift away from real time. The sound is taken from before the volume control.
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
        // The pace is set by a precise clock (59.73 Hz × multiplier), not by the sound card: its clock
        // can differ from the declared one, which would slow the game down. The audio queue is managed by the
        // rate controller on the device side (see `audio.rs`).
        if speed == UNCAPPED && !paused {
            next_frame = Instant::now();
        } else {
            // A turbo batch has `speed` emulated frames and is shown as one picture, so it
            // takes exactly one refresh period (multiplying it by `speed` would
            // give 1× speed regardless of the setting).
            next_frame += FRAME_TIME;
            let now = Instant::now();
            if next_frame > now {
                wait_until(next_frame);
            } else if now - next_frame > Duration::from_millis(100) {
                next_frame = now; // long delay (e.g. the window froze): we do not try to catch up
            }
        }

        // --- picture ---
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

        // Written to disk 0.5 s after the last change (games often save many times in a row).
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
    // After saving the game, so that the state is newer than the save.
    if keeps_resume_point(frame_no, resume_available(&machine.rom_path)) {
        let _ = std::fs::write(
            resume_thumb_path(&machine.rom_path),
            thumbnail(gba.framebuffer()),
        );
        let _ = std::fs::write(resume_path(&machine.rom_path), gba.save_state());
    }
}

/// Closes the recording (if there is one), writes the file and notifies the interface.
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

/// Waits until the given moment: puts the thread to sleep for most of the time and waits the last millisecond
/// actively, because `sleep` on Windows can be off by a fraction of a millisecond.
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

/// Thumbnail 120×80 (RGB): every other pixel on both axes.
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
        assert!(!resume_available(&rom), "there is no state");
        at(&resume_path(&rom), 1000);
        assert!(resume_available(&rom), "a game without a save");
        at(&dir.join("game.sav"), 900);
        assert!(resume_available(&rom));
        at(&dir.join("game.sav"), 2000);
        assert!(!resume_available(&rom), "the save is newer than the state");
        assert!(keeps_resume_point(1, false), "there is nothing to lose");
        assert!(
            !keeps_resume_point(1, true),
            "a short session keeps the old point"
        );
        assert!(keeps_resume_point(RESUME_MIN_FRAMES, true));
        assert!(!keeps_resume_point(0, false));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn save_is_searched_under_other_emulator_extensions() {
        let c = save_candidates(Path::new("games/zelda.sav"));
        assert_eq!(
            c[0],
            PathBuf::from("games/zelda.sav"),
            "our own file takes precedence"
        );
        assert!(c.contains(&PathBuf::from("games/zelda.srm")));
        assert!(c.contains(&PathBuf::from("games/zelda.dsv")));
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
        let text = describe_save_load(Path::new("zelda.srm"), ours, &nocash).expect("a message");
        assert!(
            text.contains("zelda.srm") && text.contains("No$GBA") && text.contains("Flash128"),
            "{text}"
        );
    }

    /// A ROM that keeps copying the button register to the first byte of SRAM.
    fn keys_to_sram_rom() -> Vec<u8> {
        let code: [u32; 6] = [
            0xE3A0_0404, // mov r0, #0x04000000
            0xE3A0_240E, // mov r2, #0x0E000000
            0xE280_0E13, // add r0, r0, #0x130
            0xE1D0_10B0, // ldrh r1, [r0]
            0xE5C2_1000, // strb r1, [r2]
            0xEAFF_FFFC, // b to the ldrh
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
        // The file is empty for a moment at times: the emulation thread is just writing it.
        let first_byte = |path: &Path| std::fs::read(path).ok()?.first().copied();
        // State of the button register: bit cleared = pressed (A is bit 0, B is bit 1).
        let (a, b) = (0xFE, 0xFD);

        emu.shared.keys.store(1, Relaxed);
        wait_for("the save with A", || first_byte(&save_path) == Some(a));
        emu.send(Cmd::SaveState(1));
        wait_for("the state file", || {
            std::fs::metadata(dir.join("game.ss1")).is_ok_and(|m| m.len() > 0)
        });
        emu.shared.keys.store(2, Relaxed);
        wait_for("the save with B", || first_byte(&save_path) == Some(b));
        assert!(!emu.shared.can_undo_load.load(Relaxed));

        // Paused, so that the game does not immediately overwrite what the state brought.
        emu.shared.paused.store(true, Relaxed);
        emu.send(Cmd::LoadState(1));
        wait_for("the save from the state", || {
            first_byte(&save_path) == Some(a)
        });
        assert!(emu.shared.can_undo_load.load(Relaxed));

        emu.send(Cmd::UndoLoad);
        wait_for("the save after undoing", || {
            first_byte(&save_path) == Some(b)
        });
        assert_eq!(first_byte(&backup_path(&save_path)), Some(a), "backup copy");
        assert!(!emu.shared.can_undo_load.load(Relaxed));

        drop(emu);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn state_and_thumb_paths_sit_next_to_the_rom() {
        let rom = Path::new("games/zelda.gba");
        assert_eq!(state_path(rom, 3), PathBuf::from("games/zelda.ss3"));
        assert_eq!(thumb_path(rom, 3), PathBuf::from("games/zelda.ss3.rgb"));
    }
}
