//! Kvarz's graphical interface (egui): menu, game screen, side panel, diagnostic windows.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use eframe::egui::{
    self, Align2, Color32, ColorImage, Key, RichText, TextureHandle, TextureOptions, Vec2,
};
use gba_core::cheats;
use gba_core::gba::RomInfo;
use gba_core::gpio::MAX_LIGHT;
use gba_core::ppu::{HEIGHT, WIDTH};

use crate::config::Config;
use crate::debug;
use crate::emu::{self, Cmd, EmuHandle, Event, Machine};
use crate::i18n::{self, Lang, t, tf};
use crate::input;
use crate::keymap::{self, Action};
use crate::link;
use crate::script::Step;
use crate::theme::{self, ACCENT, ACCENT_DIM, CARD, CARD_HOVER, ERROR, MUTED, VIOLET, WARN};
use crate::video::{self, Filter};
use crate::widgets::{self, Icon};
use crate::{patch, png, rom};

const SLOTS: u32 = 9;
const TOAST_TIME: Duration = Duration::from_millis(2800);
/// After this many seconds without mouse movement in full screen we hide the bar and the cursor.
const HUD_TIME: Duration = Duration::from_millis(2500);
/// Size of the small texture of the ambient background (a block of 10×10 game pixels = 1 texture pixel).
const AMBIENT_W: usize = WIDTH / 10;
const AMBIENT_H: usize = HEIGHT / 10;
const FULL_UV: egui::Rect = egui::Rect {
    min: egui::pos2(0.0, 0.0),
    max: egui::pos2(1.0, 1.0),
};

/// Start options passed on the command line.
#[derive(Default)]
pub struct Launch {
    pub rom: Option<PathBuf>,
    /// `--patch`: a patch only for the ROM from the command line.
    pub patch: Option<PathBuf>,
    /// `--resume`: go straight back to the end of the previous session.
    pub resume: bool,
    pub bios: Option<PathBuf>,
    pub skip_intro: Option<bool>,
    pub audio: bool,
    pub cheats: Option<PathBuf>,
    pub script: Vec<Step>,
    /// Screenshot of the whole window after N interface frames (for visual tests) and the output path.
    pub ui_shot: Option<(PathBuf, u32)>,
    pub windows: Vec<String>,
    /// `--link-host` / `--link-join`: start hosting or join the cable at once.
    pub link_host: Option<u16>,
    pub link_join: Option<String>,
    pub layers: u16,
    pub turbo: Option<u32>,
    /// Start recording to this file at once.
    pub record: Option<PathBuf>,
    pub fullscreen: bool,
    /// Turn the microphone on at once (always off by default).
    pub mic: bool,
    /// Language from the command line (`--lang`); overrides the one saved in the settings.
    pub lang: Option<Lang>,
}

struct Toast {
    text: String,
    born: Instant,
}

#[derive(Default)]
struct Windows {
    settings: bool,
    cpu: bool,
    palette: bool,
    tiles: bool,
    layers: bool,
    help: bool,
    about: bool,
    link: bool,
    cheats: bool,
}

struct SlotInfo {
    thumb: Option<TextureHandle>,
    modified: Option<SystemTime>,
}

pub struct App {
    cfg: Config,
    launch_script: Vec<Step>,
    layers: u16,
    audio_on: bool,
    cli_cheats: Option<PathBuf>,
    emu: Option<EmuHandle>,
    info: Option<RomInfo>,
    rom_name: String,
    cheat_count: usize,
    /// The code file of the current game, its contents in the editor and the error of the last save.
    cheat_path: PathBuf,
    cheat_text: String,
    cheat_error: Option<String>,
    texture: Option<TextureHandle>,
    /// (multiplier, linear filter) used when the game texture was last built.
    tex_key: (usize, bool, Filter),
    /// Small texture with averaged colours of the picture: the "ambient" background.
    ambient: Option<TextureHandle>,
    /// The last used magnification of the picture on the screen (controls sharp scaling).
    draw_scale: f32,
    /// The last mouse movement (the control bar in full screen hides after a moment).
    last_move: Instant,
    last_recording: Option<PathBuf>,
    last_seq: u64,
    toasts: Vec<Toast>,
    slot: u32,
    slots: Vec<SlotInfo>,
    /// Thumbnails of the resume points in the list of recent games (by path of the save names).
    recent_thumbs: std::collections::HashMap<PathBuf, Option<TextureHandle>>,
    win: Windows,
    /// Link cable: the last state from the emulation thread and the form fields.
    link_state: emu::LinkEvent,
    link_port: String,
    link_addr: String,
    error: Option<String>,
    turbo_latch: bool,
    /// Tab held; tracked from raw events, because egui consumes Tab for focus navigation.
    tab_held: bool,
    /// The action whose key is being assigned (waiting for a key press).
    rebinding: Option<Action>,
    /// The console button to which a gamepad button is being assigned (waiting for a press on the gamepad).
    pad_rebinding: Option<Action>,
    /// Gamepad reading during assignment when no game is running.
    learn_pads: Option<input::Pads>,
    ui_frames: u32,
    ui_shot: Option<(PathBuf, u32)>,
    shot_requested: bool,
    shot_slot: Arc<Mutex<Option<Arc<ColorImage>>>>,
    debug_view: debug::View,
    fullscreen: bool,
    save_flash: Option<Instant>,
    /// FPS history for the graph in the status bar (a sample every ~250 ms).
    fps_hist: Vec<f32>,
    fps_sampled: Instant,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, launch: Launch) -> Self {
        theme::apply(&cc.egui_ctx);
        let mut cfg = Config::load();
        if launch.bios.is_some() {
            cfg.bios = launch.bios.clone();
        }
        if let Some(s) = launch.skip_intro {
            cfg.skip_intro = s;
        }
        if let Some(l) = launch.lang {
            cfg.language = l;
        }
        i18n::set(cfg.language);
        let mut app = Self {
            cfg,
            launch_script: launch.script,
            layers: launch.layers,
            audio_on: launch.audio,
            cli_cheats: launch.cheats,
            emu: None,
            info: None,
            rom_name: String::new(),
            cheat_count: 0,
            cheat_path: PathBuf::new(),
            cheat_text: String::new(),
            cheat_error: None,
            texture: None,
            tex_key: (1, false, Filter::Off),
            ambient: None,
            draw_scale: 0.0,
            last_move: Instant::now(),
            last_recording: None,
            last_seq: u64::MAX,
            toasts: Vec::new(),
            slot: 1,
            recent_thumbs: std::collections::HashMap::new(),
            slots: (0..SLOTS)
                .map(|_| SlotInfo {
                    thumb: None,
                    modified: None,
                })
                .collect(),
            win: Windows::default(),
            link_state: emu::LinkEvent::Closed,
            link_port: link::DEFAULT_PORT.to_string(),
            link_addr: String::new(),
            error: None,
            turbo_latch: false,
            tab_held: false,
            rebinding: None,
            pad_rebinding: None,
            learn_pads: None,
            ui_frames: 0,
            ui_shot: launch.ui_shot,
            shot_requested: false,
            shot_slot: Default::default(),
            debug_view: debug::View::default(),
            fullscreen: false,
            save_flash: None,
            fps_hist: Vec::new(),
            fps_sampled: Instant::now(),
        };
        for w in &launch.windows {
            match w.as_str() {
                "settings" => app.win.settings = true,
                "cpu" => app.win.cpu = true,
                "palette" => app.win.palette = true,
                "tiles" => app.win.tiles = true,
                "layers" => app.win.layers = true,
                "help" => app.win.help = true,
                "link" => app.win.link = true,
                "cheats" => app.win.cheats = true,
                "about" => app.win.about = true,
                _ => {}
            }
        }
        if let Some(path) = launch.rom
            && app.open_game(&cc.egui_ctx, &path, launch.patch.as_deref())
            && launch.resume
            && app
                .emu
                .as_ref()
                .is_some_and(|e| emu::resume_available(&e.rom_path))
        {
            app.send(Cmd::Resume);
        }
        if let Some(port) = launch.link_host {
            app.send(Cmd::LinkHost(port));
        } else if let Some(addr) = launch.link_join {
            app.send(Cmd::LinkJoin(addr));
        }
        if let Some(path) = launch.record {
            app.send(Cmd::StartRecording(path, app.cfg.record_scale));
        }
        if launch.mic {
            app.send(Cmd::SetMic(true));
        }
        if launch.fullscreen {
            app.set_fullscreen(&cc.egui_ctx, true);
        }
        if let Some(t) = launch.turbo {
            app.cfg.turbo_speed = t.min(16);
            app.turbo_latch = true;
        }
        app
    }

    /// Changes the interface language at once and remembers the choice.
    fn set_language(&mut self, lang: Lang) {
        if self.cfg.language != lang {
            self.cfg.language = lang;
            i18n::set(lang);
            self.cfg.save();
        }
    }

    fn toast(&mut self, text: impl Into<String>) {
        self.toasts.push(Toast {
            text: text.into(),
            born: Instant::now(),
        });
    }

    // ---- loading games -----------------------------------------------------------------

    /// Choosing a BIOS file: we check the size at once and save it in the settings.
    fn pick_bios(&mut self) {
        let Some(p) = rfd::FileDialog::new()
            .set_title(t("GBA BIOS file (16 KiB)"))
            .pick_file()
        else {
            return;
        };
        match rom::load_bios(&p) {
            Ok(_) => {
                self.cfg.bios = Some(p);
                self.cfg.save();
                self.toast(t(
                    "BIOS set – it takes effect the next time you open a game",
                ));
            }
            Err(e) => self.toast(e),
        }
    }

    fn open_rom(&mut self, ctx: &egui::Context, path: &Path) {
        // Only a patch was opened (dropped): we play the ROM of the same name with this very patch.
        if patch::is_patch_file(path) {
            match patch::rom_beside(path) {
                Some(rom) => {
                    self.open_game(ctx, &rom, Some(path));
                }
                None => self.show_open_error(
                    path,
                    t("No ROM with the same name as this patch was found. Put the patch next to its ROM and give both the same name."),
                ),
            }
        } else {
            self.open_game(ctx, path, None);
        }
    }

    /// Opens a game and returns to where the previous session ended.
    fn continue_rom(&mut self, ctx: &egui::Context, path: &Path) {
        if self.open_game(ctx, path, None) {
            self.send(Cmd::Resume);
        }
    }

    fn show_open_error(&mut self, path: &Path, message: &str) {
        self.error = Some(format!(
            "{}\n\n{message}",
            path.file_name().and_then(|n| n.to_str()).unwrap_or("file")
        ));
    }

    /// Returns `false` when the game could not be started (the previous one keeps running).
    fn open_game(&mut self, ctx: &egui::Context, path: &Path, patch_file: Option<&Path>) -> bool {
        let game = match patch::load_game(path, patch_file) {
            Ok(g) => g,
            Err(e) => {
                self.show_open_error(path, &e);
                return false;
            }
        };
        let bios = match &self.cfg.bios {
            Some(p) => match rom::load_bios(p) {
                Ok(b) => Some(b),
                Err(e) => {
                    self.toast(tf("{0} Using the built-in BIOS instead.", &[&e]));
                    None
                }
            },
            None => None,
        };
        // Codes: the default `<rom>.cht` is optional, but a faulty file is reported.
        let cheat_file = self
            .cli_cheats
            .clone()
            .unwrap_or_else(|| path.with_extension("cht"));
        let cheat_text = std::fs::read(&cheat_file)
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            .unwrap_or_default();
        let (cheats, cheat_error) = match cheats::parse(&cheat_text) {
            Ok(list) => (list, None),
            Err(e) => {
                self.toast(tf("Cheats: {0}", &[&e]));
                (Vec::new(), Some(e))
            }
        };
        self.cheat_path = cheat_file;
        self.cheat_text = cheat_text;
        self.cheat_error = cheat_error;
        self.cheat_count = cheats.len();
        // The old game must close (and save) before the new one starts.
        self.emu = None;
        self.recent_thumbs.clear();
        let machine = Machine {
            rom: game.rom,
            bios,
            skip_intro: self.cfg.skip_intro,
            save_path: game.save_base.with_extension("sav"),
            rom_path: game.save_base,
            cheats,
            script: self.launch_script.clone(),
            layers: self.layers,
        };
        self.rom_name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("GBA")
            .to_owned();
        self.emu = Some(EmuHandle::spawn(
            machine,
            self.audio_on,
            ctx.clone(),
            &self.cfg,
        ));
        self.info = None;
        self.error = None;
        self.last_seq = u64::MAX;
        self.cfg.remember(path);
        self.cfg.save();
        self.turbo_latch = false;
        self.refresh_slots(ctx);
        self.toast(tf("Started: {0}", &[&self.rom_name]));
        if let Some(name) = game.patch.as_ref().and_then(|p| p.file_name()) {
            self.toast(tf(
                "Patch applied: {0} (saved separately from the original)",
                &[&name.to_string_lossy()],
            ));
        }
        true
    }

    /// If the listed game has a resume point: its thumbnail (`Some(None)`: without a picture).
    fn resume_point(&mut self, ctx: &egui::Context, rom: &Path) -> Option<Option<TextureHandle>> {
        let base = if patch::find_beside(rom).is_some() {
            patch::patched_name(rom)
        } else {
            rom.to_path_buf()
        };
        if !rom.exists() || !emu::resume_available(&base) {
            return None;
        }
        let thumb = self.recent_thumbs.entry(base).or_insert_with_key(|base| {
            let name = format!("resume:{}", base.display());
            load_thumb(ctx, &name, &emu::resume_thumb_path(base))
        });
        Some(thumb.clone())
    }

    fn close_game(&mut self) {
        self.recent_thumbs.clear();
        self.emu = None;
        self.info = None;
        self.texture = None;
    }

    fn pick_rom(&mut self, ctx: &egui::Context) {
        let picked = rfd::FileDialog::new()
            .set_title(t("Kvarz – choose a game"))
            .add_filter("Game Boy Advance ROM", &["gba", "agb", "bin", "zip"])
            .pick_file();
        if let Some(p) = picked {
            self.open_rom(ctx, &p);
        }
    }

    // ---- state slots -------------------------------------------------------------------

    fn refresh_slots(&mut self, ctx: &egui::Context) {
        let Some(emu) = &self.emu else { return };
        let rom_path = emu.rom_path.clone();
        for n in 1..=SLOTS {
            self.refresh_slot(ctx, &rom_path, n);
        }
    }

    fn refresh_slot(&mut self, ctx: &egui::Context, rom_path: &Path, n: u32) {
        let slot = &mut self.slots[n as usize - 1];
        slot.modified = std::fs::metadata(emu::state_path(rom_path, n))
            .and_then(|m| m.modified())
            .ok();
        slot.thumb = None;
        if slot.modified.is_none() {
            return;
        }
        slot.thumb = load_thumb(ctx, &format!("slot{n}"), &emu::thumb_path(rom_path, n));
    }

    // ---- controls ----------------------------------------------------------------------

    fn send(&self, cmd: Cmd) {
        if let Some(e) = &self.emu {
            e.send(cmd);
        }
    }

    fn toggle_pause(&mut self) {
        if let Some(e) = &self.emu {
            let p = !e.shared.paused.load(Relaxed);
            e.shared.paused.store(p, Relaxed);
            self.toast(if p { t("Paused") } else { t("Resumed") });
        }
    }

    /// Checks the codes from the editor, saves them next to the game and enables them at once.
    fn apply_cheat_text(&mut self) {
        let list = match cheats::parse(&self.cheat_text) {
            Ok(list) => list,
            Err(e) => {
                self.cheat_error = Some(e);
                return;
            }
        };
        // We do not create an empty file, but an existing one has to be cleared.
        if (!self.cheat_text.trim().is_empty() || self.cheat_path.exists())
            && let Err(e) = std::fs::write(&self.cheat_path, &self.cheat_text)
        {
            self.cheat_error = Some(tf(
                "Couldn't write {0}: {1}",
                &[&self.cheat_path.display(), &e],
            ));
            return;
        }
        self.cheat_error = None;
        self.cheat_count = list.len();
        if let Some(e) = &self.emu {
            e.shared.cheats_on.store(true, Relaxed);
        }
        self.send(Cmd::SetCheats(list));
        self.toast(t("Cheats saved"));
    }

    fn cheats_ui(&mut self, ui: &mut egui::Ui) {
        if self.emu.is_none() {
            ui.label(RichText::new(t("Load a game to use cheats")).color(MUTED));
            return;
        }
        ui.label(
            RichText::new(t(
                "One code per line: CodeBreaker (8+4 hex digits) or GameShark / Action Replay (8+8, encrypted or not). Text after # is a comment.",
            ))
            .small()
            .color(MUTED),
        );
        ui.add_space(6.0);
        ui.add(
            egui::TextEdit::multiline(&mut self.cheat_text)
                .font(egui::TextStyle::Monospace)
                .hint_text("02000100 000000FF")
                .desired_rows(10)
                .desired_width(f32::INFINITY),
        );
        if let Some(e) = &self.cheat_error {
            ui.label(RichText::new(e).color(ERROR));
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if widgets::primary_button(ui, t("Apply and save")).clicked() {
                self.apply_cheat_text();
            }
            ui.label(RichText::new(tf("{0} active cheats", &[&self.cheat_count])).color(MUTED));
        });
    }

    /// A game with a sensor in the cartridge: we say at once how it is operated.
    fn sensor_hint(&mut self, info: &RomInfo) {
        let km = self.cfg.keymap.clone();
        if info.hardware.gyro || info.hardware.tilt {
            let keys = [
                Action::TiltLeft,
                Action::TiltUp,
                Action::TiltDown,
                Action::TiltRight,
            ]
            .map(|a| km.name(a))
            .join(" ");
            self.toast(tf("Motion sensor: {0} or the right stick", &[&keys]));
        }
        if info.hardware.solar {
            let keys = format!(
                "{} {}",
                km.name(Action::LightDown),
                km.name(Action::LightUp)
            );
            self.toast(tf("Light sensor: {0} changes the sunlight", &[&keys]));
        }
    }

    fn change_light(&mut self, delta: i8) {
        let level = self
            .cfg
            .light_level
            .saturating_add_signed(delta)
            .min(MAX_LIGHT);
        self.cfg.light_level = level;
        if let Some(e) = &self.emu {
            e.shared.light.store(level, Relaxed);
        }
        if self.info.as_ref().is_some_and(|i| i.hardware.solar) {
            self.toast(tf("Sunlight: {0}/10", &[&level]));
        }
    }

    fn toggle_cheats(&mut self) {
        if let Some(e) = &self.emu {
            let v = !e.shared.cheats_on.load(Relaxed);
            e.shared.cheats_on.store(v, Relaxed);
            self.toast(if v { t("Cheats: on") } else { t("Cheats: off") });
        }
    }

    fn handle_events(&mut self, ctx: &egui::Context) {
        let mut events = Vec::new();
        if let Some(e) = &self.emu {
            while let Ok(ev) = e.events.try_recv() {
                events.push(ev);
            }
        }
        for ev in events {
            match ev {
                Event::Started(info) => {
                    self.sensor_hint(&info);
                    self.info = Some(*info);
                }
                Event::Message(m) => self.toast(m),
                Event::PadPressed(b) => self.pad_pressed(ctx, b),
                Event::SlotChanged(n) => {
                    if let Some(e) = &self.emu {
                        let p = e.rom_path.clone();
                        self.refresh_slot(ctx, &p, n);
                    }
                }
                Event::SaveWritten => self.save_flash = Some(Instant::now()),
                Event::RecordingStopped(s) => self.last_recording = Some(s.path),
                Event::Link(ev) => {
                    match &ev {
                        emu::LinkEvent::Connected(..) => self.toast(t("Link cable connected")),
                        emu::LinkEvent::Lost(_) => self.toast(t("Link cable disconnected")),
                        _ => {}
                    }
                    self.link_state = ev;
                }
            }
        }
    }

    /// One-off action of a shortcut (from the keyboard or the gamepad). "Held" shortcuts (turbo,
    /// rewind) and the sensors are handled by reading the state in [`App::keyboard`].
    fn run_shortcut(&mut self, ctx: &egui::Context, action: Action) {
        match action {
            Action::Pause => self.toggle_pause(),
            Action::FrameAdvance => self.send(Cmd::StepFrame),
            Action::Reset => self.send(Cmd::Reset),
            Action::SaveState => self.send(Cmd::SaveState(self.slot)),
            Action::LoadState => self.send(Cmd::LoadState(self.slot)),
            Action::Fullscreen => self.set_fullscreen(ctx, !self.fullscreen),
            Action::Screenshot => self.send(Cmd::Screenshot(screenshot_dir())),
            Action::Record => self.toggle_recording(),
            Action::Mic => self.toggle_mic(),
            Action::Mute => self.set_muted(!self.cfg.muted),
            Action::ColorCorrection => self.set_color(!self.cfg.color_correction),
            Action::FrameBlend => self.set_blend(!self.cfg.frame_blend),
            Action::Cheats => self.toggle_cheats(),
            Action::LightDown => self.change_light(-1),
            Action::LightUp => self.change_light(1),
            Action::SidePanel => self.cfg.show_side_panel = !self.cfg.show_side_panel,
            Action::TurboToggle => {
                self.turbo_latch = !self.turbo_latch;
                self.toast(if self.turbo_latch {
                    t("Turbo on")
                } else {
                    t("Turbo off")
                });
            }
            _ => {}
        }
    }

    /// A gamepad button was pressed: it goes to the assignment, or otherwise runs a shortcut.
    fn pad_pressed(&mut self, ctx: &egui::Context, b: input::PadButton) {
        let Some(action) = self.pad_rebinding else {
            if let Some(action) = self.cfg.pad.hotkey_for(b) {
                self.run_shortcut(ctx, action);
            }
            return;
        };
        self.pad_rebinding = None;
        let result = self.cfg.pad.set(action, b);
        if let Some(e) = &self.emu
            && let Ok(mut m) = e.shared.pad_map.lock()
        {
            *m = self.cfg.pad.clone();
        }
        match result {
            Ok(Some(o)) => self.toast(tf("{0} swapped with {1}", &[&b.name(), &o.label()])),
            Ok(None) => {}
            Err(o) => self.toast(tf("{0} is already used by {1}", &[&b.name(), &o.label()])),
        }
    }

    fn keyboard(&mut self, ctx: &egui::Context) {
        release_focus_from_buttons(ctx);
        if ctx.egui_wants_keyboard_input() {
            // Typing in a text field: the console must not see the keys, including those already
            // held, otherwise turbo or rewind would stay on.
            self.tab_held = false;
            if let Some(e) = &self.emu {
                e.shared.keys.store(0, Relaxed);
                let speed = if self.turbo_latch {
                    self.cfg.turbo_speed
                } else {
                    1
                };
                e.shared.speed.store(speed, Relaxed);
                e.shared.rewinding.store(false, Relaxed);
                e.shared.tilt_x.store(0, Relaxed);
                e.shared.tilt_y.store(0, Relaxed);
            }
            return;
        }
        // We track Tab ourselves from raw events (egui does not show it as pressed).
        let turbo_key = self.cfg.keymap.get(Action::TurboHold);
        let mut tab = self.tab_held;
        ctx.input(|i| {
            for e in &i.raw.events {
                if let egui::Event::Key { key, pressed, .. } = e
                    && *key == turbo_key
                {
                    tab = *pressed;
                }
            }
            if !i.focused {
                tab = false;
            }
        });
        self.tab_held = tab;
        // The Controls window keeps its own gamepad reading: it shows the names of connected controllers
        // and, when no game is running, catches the button being assigned (with a game the emulation thread does it).
        let polled = if self.win.help {
            self.learn_pads.get_or_insert_with(input::Pads::new).poll()
        } else {
            self.learn_pads = None;
            self.pad_rebinding = None;
            Vec::new()
        };
        if let Some(action) = self.pad_rebinding {
            if ctx.input(|i| i.key_pressed(Key::Escape)) {
                self.pad_rebinding = None;
            } else if ctx.input(|i| i.key_pressed(Key::Delete)) {
                self.cfg.pad.clear(action);
                if let Some(e) = &self.emu
                    && let Ok(mut m) = e.shared.pad_map.lock()
                {
                    *m = self.cfg.pad.clone();
                }
                self.pad_rebinding = None;
            } else {
                // The press will come as an event (with a game from the emulation thread, without one below).
                ctx.request_repaint_after(Duration::from_millis(50));
            }
        }
        if self.emu.is_none() && self.pad_rebinding.is_some() {
            for b in polled {
                self.pad_pressed(ctx, b);
            }
        }
        // While a key is being assigned (Settings → Controls) the game and shortcuts are muted:
        // the first key pressed is assigned, Esc cancels.
        if let Some(action) = self.rebinding {
            let pressed = ctx.input(|i| {
                i.events.iter().find_map(|e| match e {
                    egui::Event::Key {
                        key,
                        pressed: true,
                        repeat: false,
                        ..
                    } => Some(*key),
                    _ => None,
                })
            });
            if let Some(k) = pressed {
                if k == Key::Escape {
                    self.rebinding = None;
                } else if let other = self.cfg.keymap.action_for(k)
                    && self.cfg.keymap.set(action, k)
                {
                    self.rebinding = None;
                    if let Some(o) = other
                        && o != action
                    {
                        self.toast(tf(
                            "{0} swapped with {1}",
                            &[&keymap::key_name(k), &o.label()],
                        ));
                    }
                } else {
                    self.toast(t("That key is reserved (slots 1–9, Esc, Ctrl+O)"));
                }
            }
            if let Some(e) = &self.emu {
                e.shared.keys.store(0, Relaxed);
                e.shared.tilt_x.store(0, Relaxed);
                e.shared.tilt_y.store(0, Relaxed);
            }
            return;
        }
        let km = self.cfg.keymap.clone();
        const FIXED: [Key; 10] = [
            Key::Escape,
            Key::Num1,
            Key::Num2,
            Key::Num3,
            Key::Num4,
            Key::Num5,
            Key::Num6,
            Key::Num7,
            Key::Num8,
            Key::Num9,
        ];
        let (mask, pressed, fixed, turbo_held, rewind_held, ctrl, tilt) = ctx.input(|i| {
            // Two opposite keys at once cancel out.
            let axis = |minus, plus| {
                let held = |a| i16::from(i.key_down(km.get(a)));
                (held(plus) - held(minus)) * KEY_TILT
            };
            let mask = Action::ALL[..Action::CONSOLE_BUTTONS]
                .iter()
                .filter(|a| i.key_down(km.get(**a)))
                .filter_map(|a| a.console_bit())
                .fold(0, |acc, b| acc | b);
            let pressed: Vec<Action> = Action::ALL[Action::CONSOLE_BUTTONS..]
                .iter()
                .copied()
                .filter(|a| i.key_pressed(km.get(*a)))
                .collect();
            let fixed: Vec<Key> = FIXED.into_iter().filter(|k| i.key_pressed(*k)).collect();
            (
                mask,
                pressed,
                fixed,
                i.key_down(km.get(Action::TurboHold)) || i.modifiers.shift,
                i.key_down(km.get(Action::Rewind)),
                i.modifiers.command,
                (
                    axis(Action::TiltLeft, Action::TiltRight),
                    axis(Action::TiltUp, Action::TiltDown),
                ),
            )
        });
        if let Some(e) = &self.emu {
            e.shared.keys.store(mask, Relaxed);
            let pad = if self.pad_rebinding.is_some() {
                0
            } else {
                e.shared.pad_held.load(Relaxed)
            };
            let pad_holds = |a| {
                input::PAD_HOTKEYS
                    .iter()
                    .position(|x| *x == a)
                    .is_some_and(|i| pad >> i & 1 != 0)
            };
            e.shared.tilt_x.store(tilt.0, Relaxed);
            e.shared.tilt_y.store(tilt.1, Relaxed);
            let turbo_held = turbo_held || pad_holds(Action::TurboHold);
            let speed = if turbo_held || self.tab_held || self.turbo_latch {
                self.cfg.turbo_speed
            } else {
                1
            };
            e.shared.speed.store(speed, Relaxed);
            let rewind_held = (rewind_held && !ctrl) || pad_holds(Action::Rewind);
            e.shared.rewinding.store(rewind_held, Relaxed);
        }
        if ctx.input(|i| i.key_pressed(Key::O)) && ctrl {
            self.pick_rom(ctx);
        }
        if !ctrl {
            for action in pressed {
                self.run_shortcut(ctx, action);
            }
        }
        for k in fixed {
            match k {
                Key::Escape if self.fullscreen => self.set_fullscreen(ctx, false),
                Key::Num1 => self.slot = 1,
                Key::Num2 => self.slot = 2,
                Key::Num3 => self.slot = 3,
                Key::Num4 => self.slot = 4,
                Key::Num5 => self.slot = 5,
                Key::Num6 => self.slot = 6,
                Key::Num7 => self.slot = 7,
                Key::Num8 => self.slot = 8,
                Key::Num9 => self.slot = 9,
                _ => {}
            }
        }
    }

    fn set_fullscreen(&mut self, ctx: &egui::Context, on: bool) {
        self.fullscreen = on;
        self.last_move = Instant::now();
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(on));
    }

    fn set_muted(&mut self, on: bool) {
        self.cfg.muted = on;
        if let Some(e) = &self.emu {
            e.shared.muted.store(on, Relaxed);
        }
        self.toast(if on { t("Sound muted") } else { t("Sound on") });
    }

    fn set_volume(&mut self, v: f32) {
        self.cfg.volume = v;
        if let Some(e) = &self.emu {
            e.shared.volume_milli.store((v * 1000.0) as u32, Relaxed);
        }
    }

    fn set_color(&mut self, on: bool) {
        self.cfg.color_correction = on;
        if let Some(e) = &self.emu {
            e.shared.color.store(on, Relaxed);
        }
    }

    fn set_blend(&mut self, on: bool) {
        self.cfg.frame_blend = on;
        if let Some(e) = &self.emu {
            e.shared.blend.store(on, Relaxed);
        }
    }

    // ---- drawing -----------------------------------------------------------------------

    /// Texture multiplier and filter for the current scale: by default "sharp pixels", where the picture is first
    /// enlarged by an integer factor (nearest neighbour) and the rest up to the window size
    /// is done by the linear filter. This keeps pixels neither uneven nor blurred at a fractional
    /// scale (e.g. full screen 1080p = 6.75×).
    fn scaling(&self) -> (usize, bool, Filter) {
        let s = self.draw_scale;
        if self.cfg.smooth {
            return (1, true, Filter::Off);
        }
        let f = self.cfg.filter;
        if f != Filter::Off {
            // The filter draws lines/a grid in the texture, so it needs its own multiplier;
            // the rest up to the window size is done by the linear filter (as with ordinary sharp scaling).
            let k = f.factor(s);
            return (k, (s - k as f32).abs() > 0.01, f);
        }
        if self.cfg.integer_scale {
            return (1, false, Filter::Off);
        }
        if s > 0.0 && s < 1.0 {
            return (1, true, Filter::Off); // shrinking: the linear filter looks better than jagged edges
        }
        let (k, linear) = sharp_factor(s);
        (k, linear, Filter::Off)
    }

    fn update_texture(&mut self, ctx: &egui::Context) {
        let Some(e) = &self.emu else { return };
        let seq = e.shared.frame_seq.load(Relaxed);
        let key = self.scaling();
        if seq == self.last_seq && self.texture.is_some() && self.tex_key == key {
            return;
        }
        let (k, linear, filter) = key;
        let options = if linear {
            TextureOptions::LINEAR
        } else {
            TextureOptions::NEAREST
        };
        let mut rgba = Vec::with_capacity(WIDTH * HEIGHT * 4);
        let mut ambient = Vec::new();
        if let Ok(f) = e.shared.frame.lock() {
            for &p in f.iter() {
                rgba.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, p as u8, 255]);
            }
            if self.cfg.ambient {
                ambient = ambient_cells(&f);
            }
        }
        let image = if filter != Filter::Off {
            ColorImage::from_rgba_unmultiplied(
                [WIDTH * k, HEIGHT * k],
                &video::apply_filter(filter, &rgba, WIDTH, HEIGHT, k),
            )
        } else if k == 1 {
            ColorImage::from_rgba_unmultiplied([WIDTH, HEIGHT], &rgba)
        } else {
            ColorImage::from_rgba_unmultiplied(
                [WIDTH * k, HEIGHT * k],
                &upscale_rgba(&rgba, WIDTH, HEIGHT, k),
            )
        };
        match &mut self.texture {
            Some(t) if self.tex_key == key => t.set(image, options),
            _ => self.texture = Some(ctx.load_texture("game", image, options)),
        }
        self.tex_key = key;
        if !ambient.is_empty() {
            let small = ColorImage::from_rgba_unmultiplied([AMBIENT_W, AMBIENT_H], &ambient);
            match &mut self.ambient {
                Some(t) => t.set(small, TextureOptions::LINEAR),
                None => {
                    self.ambient = Some(ctx.load_texture("ambient", small, TextureOptions::LINEAR))
                }
            }
        }
        self.last_seq = seq;
    }

    fn menu_bar(&mut self, ui: &mut egui::Ui) {
        let km = self.cfg.keymap.clone();
        let ctx = ui.ctx().clone();
        let playing = self.emu.is_some();
        egui::MenuBar::new().ui(ui, |ui| {
            let (logo, _) = ui.allocate_exact_size(Vec2::splat(20.0), egui::Sense::hover());
            widgets::paint_logo(ui.painter(), logo.center(), 9.0);
            ui.label(RichText::new("Kvarz").strong().color(ACCENT));
            ui.add_space(6.0);
            ui.menu_button(t("File"), |ui| {
                if ui
                    .add(egui::Button::new(t("Open ROM…")).shortcut_text("Ctrl+O"))
                    .clicked()
                {
                    ui.close();
                    self.pick_rom(&ctx);
                }
                if ui.button(t("Choose BIOS file…")).clicked() {
                    ui.close();
                    self.pick_bios();
                }
                ui.add_enabled_ui(!self.cfg.recent.is_empty(), |ui| {
                    ui.menu_button(t("Recent games"), |ui| {
                        let mut chosen = None;
                        for p in self.cfg.recent.clone() {
                            let name = p
                                .file_stem()
                                .and_then(|s| s.to_str())
                                .unwrap_or("?")
                                .to_owned();
                            if ui
                                .button(name)
                                .on_hover_text(p.display().to_string())
                                .clicked()
                            {
                                chosen = Some(p);
                            }
                        }
                        if let Some(p) = chosen {
                            ui.close();
                            self.open_rom(&ctx, &p);
                        }
                    });
                });
                ui.separator();
                if ui.button(t("Open recordings folder")).clicked() {
                    let dir = video_dir();
                    let _ = std::fs::create_dir_all(&dir);
                    open_folder(&dir);
                    ui.close();
                }
                if ui
                    .add_enabled(
                        playing,
                        egui::Button::new(t("Screenshot")).shortcut_text(km.name(Action::Screenshot)),
                    )
                    .clicked()
                {
                    self.send(Cmd::Screenshot(screenshot_dir()));
                    ui.close();
                }
                if ui
                    .add_enabled(playing, egui::Button::new(t("Close game")))
                    .clicked()
                {
                    self.close_game();
                    ui.close();
                }
                ui.separator();
                if ui.button(t("Quit")).clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
            ui.menu_button(t("Emulation"), |ui| {
                let paused = self
                    .emu
                    .as_ref()
                    .is_some_and(|e| e.shared.paused.load(Relaxed));
                if ui
                    .add_enabled(
                        playing,
                        egui::Button::new(if paused { t("Resume") } else { t("Pause") })
                            .shortcut_text(km.name(Action::Pause)),
                    )
                    .clicked()
                {
                    self.toggle_pause();
                    ui.close();
                }
                if ui
                    .add_enabled(
                        playing && paused,
                        egui::Button::new(t("Frame advance")).shortcut_text(km.name(Action::FrameAdvance)),
                    )
                    .clicked()
                {
                    self.send(Cmd::StepFrame);
                }
                if ui
                    .add_enabled(playing, egui::Button::new(t("Reset")).shortcut_text(km.name(Action::Reset)))
                    .clicked()
                {
                    self.send(Cmd::Reset);
                    ui.close();
                }
                let can_continue = self
                    .emu
                    .as_ref()
                    .is_some_and(|e| emu::resume_available(&e.rom_path));
                if ui
                    .add_enabled(
                        can_continue,
                        egui::Button::new(t("Continue last session")),
                    )
                    .clicked()
                {
                    self.send(Cmd::Resume);
                    ui.close();
                }
                ui.separator();
                let recording = self
                    .emu
                    .as_ref()
                    .is_some_and(|e| e.shared.recording.load(Relaxed));
                let rec_label = if recording {
                    t("Stop recording")
                } else {
                    t("Record gameplay (AVI)")
                };
                if ui
                    .add_enabled(playing, egui::Button::new(rec_label).shortcut_text(km.name(Action::Record)))
                    .clicked()
                {
                    self.toggle_recording();
                    ui.close();
                }
                let mic_on = self
                    .emu
                    .as_ref()
                    .is_some_and(|e| e.shared.mic_on.load(Relaxed));
                let mic_label = if mic_on {
                    t("Mute microphone")
                } else {
                    t("Enable microphone (for recording)")
                };
                if ui
                    .add_enabled(playing, egui::Button::new(mic_label).shortcut_text(km.name(Action::Mic)))
                    .clicked()
                {
                    self.toggle_mic();
                    ui.close();
                }
                ui.separator();
                let turbo_label = if self.turbo_latch {
                    format!("✔ {}", t("Turbo"))
                } else {
                    t("Turbo").to_owned()
                };
                if ui
                    .add_enabled(
                        playing,
                        egui::Button::new(turbo_label).shortcut_text(format!("{} / {} / Shift", km.name(Action::TurboToggle), km.name(Action::TurboHold))),
                    )
                    .clicked()
                {
                    self.turbo_latch = !self.turbo_latch;
                }
                ui.label(
                    RichText::new(tf("Rewind: hold {0}", &[&km.name(Action::Rewind)]))
                        .color(MUTED)
                        .small(),
                );
                ui.separator();
                ui.add_enabled_ui(playing, |ui| {
                    ui.menu_button(t("Save state"), |ui| {
                        for n in 1..=SLOTS {
                            if ui.button(tf("Slot {0}", &[&n])).clicked() {
                                self.slot = n;
                                self.send(Cmd::SaveState(n));
                                ui.close();
                            }
                        }
                    });
                    ui.menu_button(t("Load state"), |ui| {
                        for n in 1..=SLOTS {
                            let has = self.slots[n as usize - 1].modified.is_some();
                            if ui
                                .add_enabled(has, egui::Button::new(tf("Slot {0}", &[&n])))
                                .clicked()
                            {
                                self.slot = n;
                                self.send(Cmd::LoadState(n));
                                ui.close();
                            }
                        }
                    });
                });
                let can_undo = self
                    .emu
                    .as_ref()
                    .is_some_and(|e| e.shared.can_undo_load.load(Relaxed));
                if ui
                    .add_enabled(can_undo, egui::Button::new(t("Undo loading a state")))
                    .clicked()
                {
                    self.send(Cmd::UndoLoad);
                    ui.close();
                }
                let cheats_on = self
                    .emu
                    .as_ref()
                    .is_some_and(|e| e.shared.cheats_on.load(Relaxed));
                let label = format!(
                    "{}{}",
                    if cheats_on { "✔ " } else { "" },
                    tf("Cheats ({0})", &[&self.cheat_count])
                );
                if ui
                    .add_enabled(
                        playing && self.cheat_count > 0,
                        egui::Button::new(label).shortcut_text(km.name(Action::Cheats)),
                    )
                    .clicked()
                {
                    self.toggle_cheats();
                }
            });
            ui.menu_button(t("View"), |ui| {
                ui.checkbox(
                    &mut self.cfg.show_side_panel,
                    tf("Side panel  ({0})", &[&km.name(Action::SidePanel)]),
                );
                let mut fs = self.fullscreen;
                if ui
                    .checkbox(
                        &mut fs,
                        tf("Fullscreen  ({0})", &[&km.name(Action::Fullscreen)]),
                    )
                    .changed()
                {
                    self.set_fullscreen(&ctx, fs);
                }
                ui.separator();
                ui.checkbox(&mut self.cfg.integer_scale, t("Integer scaling only"))
                    .on_hover_text(
                        t("The picture is always a whole multiple of 240×160 (black/ambient margins around it)"),
                    );
                ui.checkbox(&mut self.cfg.smooth, t("Smoothing (blurred pixels)"))
                    .on_hover_text(t("The picture is sharp by default; this enables a plain linear filter"));
                ui.checkbox(&mut self.cfg.ambient, t("Ambient background (colours from the picture)"));
                let mut color = self.cfg.color_correction;
                if ui
                    .checkbox(
                        &mut color,
                        tf(
                            "LCD colour correction  ({0})",
                            &[&km.name(Action::ColorCorrection)],
                        ),
                    )
                    .changed()
                {
                    self.set_color(color);
                }
                let mut blend = self.cfg.frame_blend;
                if ui
                    .checkbox(
                        &mut blend,
                        tf("Frame blending  ({0})", &[&km.name(Action::FrameBlend)]),
                    )
                    .changed()
                {
                    self.set_blend(blend);
                }
                ui.separator();
                ui.menu_button(t("Language"), |ui| {
                    for l in Lang::ALL {
                        if ui
                            .radio(self.cfg.language == l, l.native_name())
                            .clicked()
                        {
                            self.set_language(l);
                            ui.close();
                        }
                    }
                });
                ui.menu_button(t("Window size"), |ui| {
                    for n in 1..=6u32 {
                        if ui
                            .button(format!(
                                "{n}×  ({}×{})",
                                WIDTH as u32 * n,
                                HEIGHT as u32 * n
                            ))
                            .clicked()
                        {
                            self.resize_window(&ctx, n);
                            ui.close();
                        }
                    }
                });
            });
            ui.menu_button(t("Sound"), |ui| {
                let mut muted = self.cfg.muted;
                if ui
                    .checkbox(&mut muted, tf("Mute  ({0})", &[&km.name(Action::Mute)]))
                    .changed()
                {
                    self.set_muted(muted);
                }
                let mut v = self.cfg.volume;
                let slider = egui::Slider::new(&mut v, 0.0..=1.5)
                    .text(t("volume"))
                    .custom_formatter(|n, _| format!("{:.0}%", n * 100.0));
                if ui.add(slider).changed() {
                    self.set_volume(v);
                }
            });
            ui.menu_button(t("Tools"), |ui| {
                ui.checkbox(&mut self.win.settings, t("Settings"));
                ui.separator();
                ui.checkbox(&mut self.win.cpu, t("CPU and I/O registers"));
                ui.checkbox(&mut self.win.palette, t("Colour palette"));
                ui.checkbox(&mut self.win.tiles, t("VRAM tiles"));
                ui.checkbox(&mut self.win.layers, t("Picture layers"));
                ui.separator();
                ui.checkbox(&mut self.win.link, t("Link cable"));
                ui.checkbox(&mut self.win.cheats, t("Cheat codes"));
            });
            ui.menu_button(t("Help"), |ui| {
                ui.checkbox(&mut self.win.help, t("Controls"));
                ui.checkbox(&mut self.win.about, t("About"));
            });
        });
    }

    fn resize_window(&mut self, ctx: &egui::Context, n: u32) {
        // Window = picture + menu and status bar (~70 px) + side panel, if any.
        let side = if self.cfg.show_side_panel && self.emu.is_some() {
            290.0
        } else {
            0.0
        };
        let size = Vec2::new(
            (WIDTH as u32 * n) as f32 + side + 28.0,
            (HEIGHT as u32 * n) as f32 + 100.0,
        );
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        let km = self.cfg.keymap.clone();
        let ctx = ui.ctx().clone();
        let Some(shared) = self.emu.as_ref().map(|e| e.shared.clone()) else {
            self.fps_hist.clear();
            ui.horizontal_centered(|ui| {
                ui.label(RichText::new(t("No game running")).color(MUTED));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("Kvarz {}", env!("CARGO_PKG_VERSION")))
                            .small()
                            .color(MUTED),
                    );
                });
            });
            return;
        };
        // FPS sampling for the graph.
        if self.fps_sampled.elapsed() >= Duration::from_millis(250) {
            self.fps_sampled = Instant::now();
            self.fps_hist.push(shared.fps10.load(Relaxed) as f32 / 10.0);
            if self.fps_hist.len() > 80 {
                self.fps_hist.remove(0);
            }
        }
        ui.horizontal_centered(|ui| {
            let fps = shared.fps10.load(Relaxed) as f32 / 10.0;
            let paused = shared.paused.load(Relaxed);
            let speed = shared.speed.load(Relaxed);
            let rewinding = shared.rewinding.load(Relaxed);
            let (color, state) = if paused {
                (WARN, t("PAUSED").to_owned())
            } else if rewinding {
                (VIOLET, t("REWIND").to_owned())
            } else if speed != 1 {
                (
                    ACCENT,
                    if speed == 0 {
                        t("TURBO MAX").to_owned()
                    } else {
                        tf("TURBO ×{0}", &[&speed])
                    },
                )
            } else {
                (Color32::from_rgb(0x5C, 0xE0, 0x8A), t("PLAYING").to_owned())
            };
            pill(ui, &state, color);
            ui.label(RichText::new(format!("{fps:.1} FPS")).monospace());
            let (spark, _) = ui.allocate_exact_size(Vec2::new(84.0, 16.0), egui::Sense::hover());
            widgets::paint_sparkline(ui.painter(), spark, &self.fps_hist, ACCENT);
            ui.label(RichText::new(format!("{:.0}%", fps / 59.7275 * 100.0)).color(MUTED));
            if shared.recording.load(Relaxed) {
                let blink = 0.55 + 0.45 * (ui.input(|i| i.time) as f32 * 5.0).sin();
                let (dot, _) = ui.allocate_exact_size(Vec2::splat(12.0), egui::Sense::hover());
                ui.painter().circle_filled(
                    dot.center(),
                    5.0,
                    widgets::REC_RED.gamma_multiply(blink),
                );
                let text = format!(
                    "REC {} · {:.1} MB",
                    widgets::format_clock(shared.rec_frames.load(Relaxed)),
                    shared.rec_bytes.load(Relaxed) as f32 / 1e6
                );
                ui.label(RichText::new(text).small().strong().color(widgets::REC_RED));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::icon_button(
                    ui,
                    26.0,
                    Icon::Fullscreen,
                    false,
                    None,
                    tf(
                        "Fullscreen ({0}, or double-click the picture)",
                        &[&km.name(Action::Fullscreen)],
                    ),
                )
                .clicked()
                {
                    self.set_fullscreen(&ctx, true);
                }
                let panel = self.cfg.show_side_panel;
                if widgets::icon_button(
                    ui,
                    26.0,
                    Icon::Panel,
                    panel,
                    None,
                    tf("Side panel ({0})", &[&km.name(Action::SidePanel)]),
                )
                .clicked()
                {
                    self.cfg.show_side_panel = !panel;
                }
                ui.separator();
                let mut v = self.cfg.volume;
                if widgets::volume_bar(ui, 96.0, &mut v, 1.5, self.cfg.muted) {
                    self.set_volume(v);
                }
                let muted = self.cfg.muted;
                if widgets::icon_button(
                    ui,
                    26.0,
                    if muted { Icon::Mute } else { Icon::Speaker },
                    muted,
                    Some(WARN),
                    tf("Mute ({0})", &[&km.name(Action::Mute)]),
                )
                .clicked()
                {
                    self.set_muted(!muted);
                }
                let mic_on = shared.mic_on.load(Relaxed);
                let mic_tip = if mic_on {
                    tf(
                        "Microphone on – click to mute ({0})",
                        &[&km.name(Action::Mic)],
                    )
                } else {
                    tf(
                        "Microphone muted – click to add your voice to recordings ({0})",
                        &[&km.name(Action::Mic)],
                    )
                };
                if widgets::icon_button(
                    ui,
                    26.0,
                    if mic_on { Icon::Mic } else { Icon::MicOff },
                    mic_on,
                    Some(widgets::REC_RED),
                    mic_tip,
                )
                .clicked()
                {
                    self.toggle_mic();
                }
                if self
                    .save_flash
                    .is_some_and(|t| t.elapsed() < Duration::from_secs(3))
                {
                    ui.separator();
                    ui.label(RichText::new(t("save written")).color(ACCENT).small());
                }
                ui.separator();
                ui.label(tf("Slot {0}", &[&self.slot]));
                let depth = shared.rewind_depth.load(Relaxed);
                ui.label(
                    RichText::new(tf(
                        "rewind {0} s",
                        &[&format!("{:.0}", depth as f32 * 2.0 / 59.7)],
                    ))
                    .color(MUTED)
                    .small(),
                );
            });
        });
    }

    fn side_panel(&mut self, ui: &mut egui::Ui) {
        let km = self.cfg.keymap.clone();
        let ctx = ui.ctx().clone();
        // A thin line separates the panel from the game picture.
        let edge = ui.max_rect().left() - 20.0;
        ui.painter().vline(
            edge,
            ui.ctx().content_rect().y_range(),
            egui::Stroke::new(1.0, theme::LINE),
        );
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
            section(ui, t("GAME"), |ui| {
                let Some(info) = &self.info else {
                    ui.label(RichText::new(t("Loading…")).color(MUTED));
                    return;
                };
                let title = if info.title.is_empty() {
                    self.rom_name.clone()
                } else {
                    info.title.clone()
                };
                ui.horizontal(|ui| {
                    let (badge, _) =
                        ui.allocate_exact_size(Vec2::splat(50.0), egui::Sense::hover());
                    widgets::paint_badge(
                        ui.painter(),
                        badge,
                        &info.game_code,
                        &widgets::initials(&title),
                    );
                    ui.vertical(|ui| {
                        ui.add_space(2.0);
                        ui.label(RichText::new(clip(&title, 18)).strong().size(16.0));
                        let save = format!(
                            "{:?}{}",
                            info.save,
                            if info.has_rtc { " + RTC" } else { "" }
                        );
                        ui.label(
                            RichText::new(format!(
                                "{} · {:.0} MiB · {save}",
                                info.game_code,
                                info.size as f32 / 1048576.0
                            ))
                            .small()
                            .color(MUTED),
                        );
                    });
                });
                if self.cheat_count > 0 {
                    ui.label(
                        RichText::new(tf("{0} active cheats", &[&self.cheat_count]))
                            .small()
                            .color(MUTED),
                    );
                }
                if !info.header_ok {
                    ui.label(
                        RichText::new(t("Warning: header checksum mismatch"))
                            .color(WARN)
                            .small(),
                    );
                }
            });
            let (paused, recording, rec_frames, mic_on, mic_level) = self
                .emu
                .as_ref()
                .map(|e| {
                    let s = &e.shared;
                    (
                        s.paused.load(Relaxed),
                        s.recording.load(Relaxed),
                        s.rec_frames.load(Relaxed),
                        s.mic_on.load(Relaxed),
                        s.mic_level.load(Relaxed) as f32 / 1000.0,
                    )
                })
                .unwrap_or_default();
            section(ui, t("CONTROLS"), |ui| {
                let gap = ui.spacing().item_spacing.x;
                let third = Vec2::new((ui.available_width() - 2.0 * gap) / 3.0, 54.0);
                let half = Vec2::new((ui.available_width() - gap) / 2.0, 54.0);
                ui.horizontal(|ui| {
                    let (icon, label) = if paused {
                        (Icon::Play, t("Resume"))
                    } else {
                        (Icon::Pause, t("Pause"))
                    };
                    if widgets::tile_button(ui, third, icon, label, paused, true)
                        .on_hover_text(km.name(Action::Pause))
                        .clicked()
                    {
                        self.toggle_pause();
                    }
                    if widgets::tile_button(ui, third, Icon::Reset, t("Reset"), false, true)
                        .on_hover_text(km.name(Action::Reset))
                        .clicked()
                    {
                        self.send(Cmd::Reset);
                    }
                    if widgets::tile_button(
                        ui,
                        third,
                        Icon::Fast,
                        t("Turbo"),
                        self.turbo_latch,
                        true,
                    )
                    .on_hover_text(format!(
                        "{} / {}",
                        km.name(Action::TurboToggle),
                        km.name(Action::TurboHold)
                    ))
                    .clicked()
                    {
                        self.turbo_latch = !self.turbo_latch;
                    }
                });
                ui.horizontal(|ui| {
                    if widgets::tile_button(ui, half, Icon::Camera, t("Screenshot"), false, true)
                        .on_hover_text(km.name(Action::Screenshot))
                        .clicked()
                    {
                        self.send(Cmd::Screenshot(screenshot_dir()));
                    }
                    if widgets::tile_button(
                        ui,
                        half,
                        Icon::Fullscreen,
                        t("Fullscreen"),
                        false,
                        true,
                    )
                    .on_hover_text(tf(
                        "{0} or double-click the picture",
                        &[&km.name(Action::Fullscreen)],
                    ))
                    .clicked()
                    {
                        self.set_fullscreen(&ctx, true);
                    }
                });
            });
            section(ui, t("RECORDING"), |ui| {
                let gap = ui.spacing().item_spacing.x;
                let half = Vec2::new((ui.available_width() - gap) / 2.0, 54.0);
                ui.horizontal(|ui| {
                    let (icon, label) = if recording {
                        (Icon::Stop, widgets::format_clock(rec_frames))
                    } else {
                        (Icon::Record, t("Record").to_owned())
                    };
                    let tip = if recording {
                        tf("Stop recording ({0})", &[&km.name(Action::Record)])
                    } else {
                        tf(
                            "Record gameplay to a video file ({0})",
                            &[&km.name(Action::Record)],
                        )
                    };
                    if widgets::tile_button_with(
                        ui,
                        half,
                        icon,
                        &label,
                        recording,
                        true,
                        widgets::REC_RED,
                    )
                    .on_hover_text(tip)
                    .clicked()
                    {
                        self.toggle_recording();
                    }
                    let (icon, label) = if mic_on {
                        (Icon::Mic, t("Microphone"))
                    } else {
                        (Icon::MicOff, t("Microphone"))
                    };
                    let tip = if mic_on {
                        tf("Mute microphone ({0})", &[&km.name(Action::Mic)])
                    } else {
                        tf(
                            "Add your voice to recordings ({0})",
                            &[&km.name(Action::Mic)],
                        )
                    };
                    if widgets::tile_button_with(
                        ui,
                        half,
                        icon,
                        label,
                        mic_on,
                        true,
                        widgets::REC_RED,
                    )
                    .on_hover_text(tip)
                    .clicked()
                    {
                        self.toggle_mic();
                    }
                });
                if mic_on {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(t("level")).small().color(MUTED));
                        widgets::level_meter(ui, ui.available_width(), mic_level);
                    });
                } else {
                    ui.label(
                        RichText::new(t("The microphone is muted – nothing is captured."))
                            .small()
                            .color(MUTED),
                    );
                }
                if let Some(path) = self.last_recording.clone() {
                    ui.horizontal(|ui| {
                        let name = path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("recording");
                        ui.label(RichText::new(clip(name, 24)).small().color(MUTED));
                        if ui
                            .small_button(t("Show"))
                            .on_hover_text(t("Open the recording's folder"))
                            .clicked()
                        {
                            open_folder(path.parent().unwrap_or(Path::new(".")));
                        }
                    });
                }
            });
            section(ui, t("SAVE STATES"), |ui| self.slots_ui(ui));
        });
    }

    fn slots_ui(&mut self, ui: &mut egui::Ui) {
        let km = self.cfg.keymap.clone();
        // Three columns fill the whole width of the card.
        let cell_w = ((ui.available_width() - 16.0) / 3.0).floor();
        let thumb = Vec2::new(cell_w, cell_w * emu::THUMB_H as f32 / emu::THUMB_W as f32);
        let mut load_now = None;
        ui.horizontal(|ui| {
            if widgets::primary_button(ui, &tf("Save  {0}", &[&km.name(Action::SaveState)]))
                .clicked()
            {
                self.send(Cmd::SaveState(self.slot));
            }
            let has = self.slots[self.slot as usize - 1].modified.is_some();
            if ui
                .add_enabled(
                    has,
                    egui::Button::new(tf("Load  {0}", &[&km.name(Action::LoadState)])),
                )
                .clicked()
            {
                self.send(Cmd::LoadState(self.slot));
            }
        });
        ui.add_space(4.0);
        egui::Grid::new("slots").spacing([8.0, 8.0]).show(ui, |ui| {
            for n in 1..=SLOTS {
                let selected = self.slot == n;
                let slot = &self.slots[n as usize - 1];
                let (rect, resp) = ui.allocate_exact_size(thumb, egui::Sense::click());
                let painter = ui.painter_at(rect.expand(3.0));
                painter.rect_filled(rect, 6.0, Color32::from_rgb(0x0B, 0x0D, 0x12));
                if let Some(t) = &slot.thumb {
                    painter.image(t.id(), rect, FULL_UV, Color32::WHITE);
                } else {
                    painter.text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        if slot.modified.is_some() {
                            "?"
                        } else {
                            t("empty")
                        },
                        egui::FontId::proportional(12.0),
                        MUTED,
                    );
                }
                let stroke = if selected {
                    egui::Stroke::new(2.0, ACCENT)
                } else if resp.hovered() {
                    egui::Stroke::new(1.0, ACCENT_DIM)
                } else {
                    egui::Stroke::new(1.0, theme::LINE)
                };
                painter.rect_stroke(rect, 6.0, stroke, egui::StrokeKind::Outside);
                let number_color = if selected { ACCENT } else { Color32::WHITE };
                painter.text(
                    rect.left_top() + egui::vec2(6.0, 4.0),
                    Align2::LEFT_TOP,
                    n.to_string(),
                    egui::FontId::proportional(13.0),
                    number_color,
                );
                let tip = match slot.modified {
                    Some(t) => tf(
                        "Slot {0} – saved {1} (double-click to load)",
                        &[&n, &format_age(t)],
                    ),
                    None => tf("Slot {0} – empty", &[&n]),
                };
                let resp = resp.on_hover_text(tip);
                if resp.clicked() {
                    self.slot = n;
                }
                if resp.double_clicked() && slot.modified.is_some() {
                    load_now = Some(n);
                }
                if n % 3 == 0 {
                    ui.end_row();
                }
            }
        });
        if let Some(n) = load_now {
            self.send(Cmd::LoadState(n));
        }
    }

    fn game_view(&mut self, ui: &mut egui::Ui) {
        let rect = ui.max_rect();
        ui.painter().rect_filled(rect, 0.0, theme::BG);
        let Some(tex) = self.texture.clone() else {
            ui.centered_and_justified(|ui| {
                ui.label(RichText::new(t("Starting…")).color(MUTED).size(18.0));
            });
            return;
        };
        // Fill outside the picture: blurred colours from the game itself (a small texture stretched with a linear filter).
        if self.cfg.ambient
            && let Some(a) = &self.ambient
        {
            ui.painter()
                .image(a.id(), rect, FULL_UV, Color32::from_gray(96));
        }
        let (w, h) = (WIDTH as f32, HEIGHT as f32);
        let margin = if self.fullscreen { 0.0 } else { 24.0 };
        let avail = rect.shrink(margin).size();
        let mut scale = (avail.x / w).min(avail.y / h).max(0.1);
        if self.cfg.integer_scale && scale >= 1.0 {
            scale = scale.floor();
        }
        self.draw_scale = scale;
        let img = egui::Rect::from_center_size(rect.center(), Vec2::new(w * scale, h * scale));
        let (paused, rewinding, speed, recording, rec_frames) = self
            .emu
            .as_ref()
            .map(|e| {
                let s = &e.shared;
                (
                    s.paused.load(Relaxed),
                    s.rewinding.load(Relaxed),
                    s.speed.load(Relaxed),
                    s.recording.load(Relaxed),
                    s.rec_frames.load(Relaxed),
                )
            })
            .unwrap_or((false, false, 1, false, 0));
        let painter = ui.painter();
        // A soft shadow separates the picture from the background.
        for i in (1..=4u8).rev() {
            painter.rect_filled(
                img.expand(i as f32 * 5.0),
                6.0 + i as f32 * 4.0,
                Color32::from_black_alpha(16),
            );
        }
        painter.image(tex.id(), img, FULL_UV, Color32::WHITE);
        if paused {
            painter.rect_filled(img, 0.0, Color32::from_black_alpha(120));
            widgets::paint_icon(
                painter,
                img.center() - egui::vec2(0.0, 22.0),
                64.0,
                Icon::Pause,
                Color32::WHITE,
            );
            painter.text(
                img.center() + egui::vec2(0.0, 30.0),
                Align2::CENTER_CENTER,
                t("PAUSED"),
                egui::FontId::proportional(20.0),
                Color32::from_white_alpha(220),
            );
        }
        // Speed badge in the corner while turbo is on.
        if speed != 1 {
            let label = if speed == 0 {
                "MAX".to_owned()
            } else {
                format!("×{speed}")
            };
            let pill = egui::Rect::from_min_size(
                img.right_top() + egui::vec2(-78.0, 10.0),
                Vec2::new(68.0, 26.0),
            );
            painter.rect_filled(pill, 13.0, Color32::from_black_alpha(170));
            painter.rect_stroke(
                pill,
                13.0,
                egui::Stroke::new(1.0, ACCENT),
                egui::StrokeKind::Inside,
            );
            widgets::paint_icon(
                painter,
                pill.left_center() + egui::vec2(17.0, 0.0),
                16.0,
                Icon::Fast,
                ACCENT,
            );
            painter.text(
                pill.right_center() - egui::vec2(10.0, 0.0),
                Align2::RIGHT_CENTER,
                label,
                egui::FontId::proportional(13.0),
                ACCENT,
            );
        }
        if recording {
            let pill = egui::Rect::from_min_size(
                img.left_top() + egui::vec2(10.0, 10.0),
                Vec2::new(96.0, 26.0),
            );
            painter.rect_filled(pill, 13.0, Color32::from_black_alpha(170));
            let blink = 0.55 + 0.45 * (ui.input(|i| i.time) as f32 * 5.0).sin();
            painter.circle_filled(
                pill.left_center() + egui::vec2(15.0, 0.0),
                5.5,
                widgets::REC_RED.gamma_multiply(blink),
            );
            painter.text(
                pill.right_center() - egui::vec2(10.0, 0.0),
                Align2::RIGHT_CENTER,
                widgets::format_clock(rec_frames),
                egui::FontId::monospace(13.0),
                Color32::WHITE,
            );
        }
        if rewinding {
            painter.text(
                img.left_bottom() + egui::vec2(10.0, -10.0),
                Align2::LEFT_BOTTOM,
                t("rewind"),
                egui::FontId::proportional(16.0),
                VIOLET,
            );
        }
        // A double click on the picture toggles full screen.
        if ui
            .interact(img, egui::Id::NULL.with("screen"), egui::Sense::click())
            .double_clicked()
        {
            let ctx = ui.ctx().clone();
            self.set_fullscreen(&ctx, !self.fullscreen);
        }
    }

    /// Floating control bar in full screen, visible only after the mouse moves.
    fn fullscreen_hud(&mut self, ctx: &egui::Context) {
        let km = self.cfg.keymap.clone();
        if self.last_move.elapsed() >= HUD_TIME {
            ctx.output_mut(|o| o.cursor_icon = egui::CursorIcon::None);
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(200));
        let Some(shared) = self.emu.as_ref().map(|e| e.shared.clone()) else {
            return;
        };
        let (paused, recording) = (shared.paused.load(Relaxed), shared.recording.load(Relaxed));
        egui::Area::new(egui::Id::NULL.with("fs_hud"))
            .anchor(Align2::CENTER_BOTTOM, [0.0, -26.0])
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(Color32::from_rgba_unmultiplied(8, 10, 14, 215))
                    .stroke(egui::Stroke::new(1.0, theme::LINE))
                    .corner_radius(20.0)
                    .inner_margin(egui::Margin::symmetric(14, 8))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let b = 38.0;
                            if widgets::icon_button(
                                ui,
                                b,
                                if paused { Icon::Play } else { Icon::Pause },
                                paused,
                                None,
                                tf("Pause ({0})", &[&km.name(Action::Pause)]),
                            )
                            .clicked()
                            {
                                self.toggle_pause();
                            }
                            if widgets::icon_button(
                                ui,
                                b,
                                Icon::Reset,
                                false,
                                None,
                                tf("Reset ({0})", &[&km.name(Action::Reset)]),
                            )
                            .clicked()
                            {
                                self.send(Cmd::Reset);
                            }
                            if widgets::icon_button(
                                ui,
                                b,
                                Icon::Fast,
                                self.turbo_latch,
                                None,
                                tf("Turbo ({0})", &[&km.name(Action::TurboToggle)]),
                            )
                            .clicked()
                            {
                                self.turbo_latch = !self.turbo_latch;
                            }
                            ui.separator();
                            if widgets::icon_button(
                                ui,
                                b,
                                Icon::Camera,
                                false,
                                None,
                                tf("Screenshot ({0})", &[&km.name(Action::Screenshot)]),
                            )
                            .clicked()
                            {
                                self.send(Cmd::Screenshot(screenshot_dir()));
                            }
                            let rec_icon = if recording { Icon::Stop } else { Icon::Record };
                            if widgets::icon_button(
                                ui,
                                b,
                                rec_icon,
                                recording,
                                Some(widgets::REC_RED),
                                if recording {
                                    tf("Stop recording ({0})", &[&km.name(Action::Record)])
                                } else {
                                    tf("Record ({0})", &[&km.name(Action::Record)])
                                },
                            )
                            .clicked()
                            {
                                self.toggle_recording();
                            }
                            if recording {
                                ui.label(
                                    RichText::new(widgets::format_clock(
                                        shared.rec_frames.load(Relaxed),
                                    ))
                                    .monospace()
                                    .color(widgets::REC_RED),
                                );
                            }
                            let mic_on = shared.mic_on.load(Relaxed);
                            if widgets::icon_button(
                                ui,
                                b,
                                if mic_on { Icon::Mic } else { Icon::MicOff },
                                mic_on,
                                Some(widgets::REC_RED),
                                if mic_on {
                                    tf("Mute microphone ({0})", &[&km.name(Action::Mic)])
                                } else {
                                    tf("Unmute microphone ({0})", &[&km.name(Action::Mic)])
                                },
                            )
                            .clicked()
                            {
                                self.toggle_mic();
                            }
                            ui.separator();
                            let muted = self.cfg.muted;
                            if widgets::icon_button(
                                ui,
                                b,
                                if muted { Icon::Mute } else { Icon::Speaker },
                                muted,
                                Some(WARN),
                                tf("Mute ({0})", &[&km.name(Action::Mute)]),
                            )
                            .clicked()
                            {
                                self.set_muted(!muted);
                            }
                            let mut v = self.cfg.volume;
                            if widgets::volume_bar(ui, 110.0, &mut v, 1.5, muted) {
                                self.set_volume(v);
                            }
                            ui.separator();
                            if widgets::icon_button(
                                ui,
                                b,
                                Icon::Restore,
                                false,
                                None,
                                t("Leave fullscreen (Esc)"),
                            )
                            .clicked()
                            {
                                self.set_fullscreen(ctx, false);
                            }
                        });
                    });
            });
    }

    fn toggle_mic(&mut self) {
        let Some(e) = &self.emu else { return };
        let on = !e.shared.mic_on.load(Relaxed);
        self.send(Cmd::SetMic(on));
    }

    fn set_mic_gain(&mut self, g: f32) {
        self.cfg.mic_gain = g;
        if let Some(e) = &self.emu {
            e.shared.mic_gain_milli.store((g * 1000.0) as u32, Relaxed);
        }
    }

    fn toggle_recording(&mut self) {
        let Some(e) = &self.emu else { return };
        if e.shared.recording.load(Relaxed) {
            self.send(Cmd::StopRecording);
            return;
        }
        let stem: String = self
            .rom_name
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let path = video_dir().join(format!(
            "{stem}-{}.avi",
            chrono::Local::now().format("%Y%m%d-%H%M%S")
        ));
        self.send(Cmd::StartRecording(path, self.cfg.record_scale));
    }

    fn welcome(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        // Language choice in the corner of the start screen, visible from the first run.
        egui::Area::new(egui::Id::NULL.with("welcome_language"))
            .anchor(Align2::RIGHT_TOP, [-16.0, 12.0])
            .show(&ctx, |ui| {
                if let Some(l) = language_combo(ui, "welcome_language_combo", self.cfg.language) {
                    self.set_language(l);
                }
            });
        let mut open: Option<PathBuf> = None;
        let mut resume: Option<PathBuf> = None;
        // Background: a gentle gradient and a glow behind the logo.
        let full = ui.max_rect();
        widgets::gradient_rect(
            ui.painter(),
            full,
            theme::BG,
            widgets::mix(theme::BG, VIOLET, 0.12),
        );
        let glow_center = egui::pos2(
            full.center().x,
            full.top() + (full.height() * 0.2).clamp(110.0, 190.0),
        );
        widgets::paint_glow(ui.painter(), glow_center, 300.0, ACCENT, 70);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space((ui.available_height() * 0.06).clamp(16.0, 70.0));
                    let (logo, _) =
                        ui.allocate_exact_size(Vec2::new(130.0, 118.0), egui::Sense::hover());
                    widgets::paint_logo(ui.painter(), logo.center(), 54.0);
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("KVARZ")
                            .size(48.0)
                            .strong()
                            .color(theme::TEXT)
                            .extra_letter_spacing(12.0),
                    );
                    ui.label(
                        RichText::new(t("Game Boy Advance emulator"))
                            .size(16.0)
                            .color(MUTED),
                    );
                    ui.add_space(22.0);
                    let open_btn = egui::Button::new(
                        RichText::new(t("Open ROM…"))
                            .size(17.0)
                            .strong()
                            .color(Color32::BLACK),
                    )
                    .fill(ACCENT)
                    .corner_radius(12.0);
                    if ui
                        .add_sized([280.0, 48.0], open_btn)
                        .on_hover_text("Ctrl+O")
                        .clicked()
                    {
                        self.pick_rom(&ctx);
                    }
                    ui.add_space(14.0);
                    // Drop zone with a dashed border.
                    let (zone, _) =
                        ui.allocate_exact_size(Vec2::new(480.0, 54.0), egui::Sense::hover());
                    let dash = egui::Stroke::new(1.2, theme::ACCENT_DIM);
                    let outline = [
                        zone.left_top(),
                        zone.right_top(),
                        zone.right_bottom(),
                        zone.left_bottom(),
                        zone.left_top(),
                    ];
                    ui.painter()
                        .extend(egui::Shape::dashed_line(&outline, dash, 7.0, 6.0));
                    ui.painter().text(
                        zone.center(),
                        Align2::CENTER_CENTER,
                        t("or drag a .gba or .zip file onto this window"),
                        egui::FontId::proportional(14.0),
                        MUTED,
                    );
                    if let Some(err) = self.error.clone() {
                        ui.add_space(16.0);
                        egui::Frame::new()
                            .fill(Color32::from_rgb(0x2A, 0x16, 0x1B))
                            .stroke(egui::Stroke::new(1.0, ERROR))
                            .corner_radius(10.0)
                            .inner_margin(14.0)
                            .show(ui, |ui| {
                                ui.set_max_width(460.0);
                                ui.label(
                                    RichText::new(t("Can't start the game"))
                                        .color(ERROR)
                                        .strong(),
                                );
                                ui.label(err);
                            });
                    }
                    if !self.cfg.recent.is_empty() {
                        ui.add_space(26.0);
                        ui.label(
                            RichText::new(t("RECENT GAMES"))
                                .small()
                                .color(MUTED)
                                .extra_letter_spacing(1.5),
                        );
                        ui.add_space(6.0);
                        for p in self.cfg.recent.clone() {
                            let name = p
                                .file_stem()
                                .and_then(|s| s.to_str())
                                .unwrap_or("?")
                                .to_owned();
                            let dir = p
                                .parent()
                                .map(|d| d.display().to_string())
                                .unwrap_or_default();
                            let exists = p.exists();
                            let point = self.resume_point(&ctx, &p);
                            let (rect, resp) = ui
                                .allocate_exact_size(Vec2::new(480.0, 60.0), egui::Sense::click());
                            let hot = resp.hovered() && exists;
                            let painter = ui.painter();
                            painter.rect_filled(rect, 12.0, if hot { CARD_HOVER } else { CARD });
                            painter.rect_stroke(
                                rect,
                                12.0,
                                egui::Stroke::new(
                                    1.0,
                                    if hot {
                                        ACCENT_DIM
                                    } else {
                                        Color32::from_rgb(0x26, 0x2B, 0x38)
                                    },
                                ),
                                egui::StrokeKind::Inside,
                            );
                            // Left 60×40 box: the screen from the end of the last session, or initials.
                            let badge = egui::Rect::from_min_size(
                                rect.left_top() + egui::vec2(10.0, 10.0),
                                egui::vec2(60.0, 40.0),
                            );
                            match &point {
                                Some(Some(thumb)) => {
                                    painter.image(thumb.id(), badge, FULL_UV, Color32::WHITE);
                                }
                                _ => widgets::paint_badge(
                                    painter,
                                    egui::Rect::from_center_size(badge.center(), Vec2::splat(40.0)),
                                    &name,
                                    &widgets::initials(&name),
                                ),
                            }
                            let color = if exists { theme::TEXT } else { MUTED };
                            painter.text(
                                rect.left_top() + egui::vec2(82.0, 12.0),
                                Align2::LEFT_TOP,
                                ellipsize(&name, if point.is_some() { 30 } else { 38 }),
                                egui::FontId::proportional(15.5),
                                color,
                            );
                            let sub = if !exists {
                                t("file not found").to_owned()
                            } else if dir.is_empty() {
                                t("working directory").to_owned()
                            } else {
                                clip(&dir, if point.is_some() { 40 } else { 55 })
                            };
                            painter.text(
                                rect.left_top() + egui::vec2(82.0, 34.0),
                                Align2::LEFT_TOP,
                                sub,
                                egui::FontId::proportional(12.0),
                                MUTED,
                            );
                            if point.is_some() {
                                let button = egui::Rect::from_center_size(
                                    rect.right_center() - egui::vec2(66.0, 0.0),
                                    egui::vec2(108.0, 32.0),
                                );
                                // Added after the row, so it is the one that gets clicks in its area.
                                let cont = ui.interact(
                                    button,
                                    resp.id.with("continue"),
                                    egui::Sense::click(),
                                );
                                let painter = ui.painter();
                                painter.rect_filled(
                                    button,
                                    9.0,
                                    if cont.hovered() { ACCENT } else { ACCENT_DIM },
                                );
                                painter.text(
                                    button.center(),
                                    Align2::CENTER_CENTER,
                                    t("Continue"),
                                    egui::FontId::proportional(13.5),
                                    if cont.hovered() {
                                        Color32::BLACK
                                    } else {
                                        theme::TEXT
                                    },
                                );
                                if cont.clicked() {
                                    resume = Some(p.clone());
                                }
                            } else if hot {
                                widgets::paint_icon(
                                    painter,
                                    rect.right_center() - egui::vec2(26.0, 0.0),
                                    22.0,
                                    Icon::Play,
                                    ACCENT,
                                );
                            }
                            if resp.clicked() && exists {
                                open = Some(p);
                            }
                        }
                    }
                    ui.add_space(28.0);
                    ui.horizontal_wrapped(|ui| {
                        // Key hints in "chips", centred with a fixed gap.
                        let km = &self.cfg.keymap;
                        let hints = [
                            (
                                format!("{} / {}", km.name(Action::A), km.name(Action::B)),
                                "A / B",
                            ),
                            (km.name(Action::Start), t("Start")),
                            (km.name(Action::TurboToggle), t("turbo")),
                            (
                                format!(
                                    "{} / {}",
                                    km.name(Action::SaveState),
                                    km.name(Action::LoadState)
                                ),
                                t("save / load"),
                            ),
                            (km.name(Action::Rewind), t("rewind")),
                        ];
                        let total: f32 = 790.0;
                        ui.add_space(((ui.available_width() - total) / 2.0).max(0.0));
                        for (k, v) in hints {
                            widgets::keycap(ui, &k);
                            ui.label(RichText::new(v).small().color(MUTED));
                            ui.add_space(6.0);
                        }
                    });
                });
            });
        if let Some(p) = resume {
            self.continue_rom(&ctx, &p);
        } else if let Some(p) = open {
            self.open_rom(&ctx, &p);
        }
    }

    fn toasts(&mut self, ctx: &egui::Context) {
        self.toasts.retain(|t| t.born.elapsed() < TOAST_TIME);
        if self.toasts.is_empty() {
            return;
        }
        // In full screen the floating bar takes the bottom, so messages go higher.
        let lift = if self.fullscreen { -110.0 } else { -44.0 };
        egui::Area::new(egui::Id::unique("toasts"))
            .anchor(Align2::CENTER_BOTTOM, [0.0, lift])
            .interactable(false)
            .show(ctx, |ui| {
                for t in self.toasts.iter().rev().take(4).rev() {
                    let age = t.born.elapsed().as_secs_f32();
                    let fade = (1.0 - ((age - 2.2) / 0.6).clamp(0.0, 1.0)).clamp(0.0, 1.0);
                    egui::Frame::new()
                        .fill(Color32::from_rgba_unmultiplied(
                            0x10,
                            0x13,
                            0x1A,
                            (235.0 * fade) as u8,
                        ))
                        .stroke(egui::Stroke::new(
                            1.0,
                            Color32::from_rgba_unmultiplied(0x3F, 0xD0, 0xC9, (140.0 * fade) as u8),
                        ))
                        .corner_radius(10.0)
                        .inner_margin(egui::Margin::symmetric(14, 8))
                        .show(ui, |ui| {
                            ui.label(RichText::new(&t.text).color(
                                Color32::from_rgba_unmultiplied(
                                    0xE6,
                                    0xE9,
                                    0xF0,
                                    (255.0 * fade) as u8,
                                ),
                            ));
                        });
                }
            });
        ctx.request_repaint_after(Duration::from_millis(60));
    }

    fn windows(&mut self, ctx: &egui::Context) {
        // Tall windows (settings, help) scroll instead of going off the screen.
        let win_max = (ctx.content_rect().height() - 120.0).max(260.0);
        let mut settings = self.win.settings;
        egui::Window::new(t("Settings"))
            .id(egui::Id::NULL.with("win_settings"))
            .open(&mut settings)
            .default_width(400.0)
            .default_pos([40.0, 60.0])
            .resizable(false)
            .scroll([false, true])
            .max_height(win_max)
            .show(ctx, |ui| self.settings_ui(ui));
        self.win.settings = settings;

        let mut help = self.win.help;
        egui::Window::new(t("Controls"))
            .id(egui::Id::NULL.with("win_controls"))
            .open(&mut help)
            .default_pos([470.0, 80.0])
            .resizable(false)
            .scroll([false, true])
            .max_height(win_max)
            .show(ctx, |ui| self.controls_ui(ui));
        self.win.help = help;

        let mut link_open = self.win.link;
        egui::Window::new(t("Link cable"))
            .id(egui::Id::NULL.with("win_link"))
            .open(&mut link_open)
            .default_pos([60.0, 90.0])
            .resizable(false)
            .show(ctx, |ui| self.link_ui(ui));
        self.win.link = link_open;

        let mut cheats_open = self.win.cheats;
        egui::Window::new(t("Cheat codes"))
            .id(egui::Id::NULL.with("win_cheats"))
            .open(&mut cheats_open)
            .default_width(360.0)
            .default_pos([80.0, 110.0])
            .resizable(false)
            .scroll([false, true])
            .max_height(win_max)
            .show(ctx, |ui| self.cheats_ui(ui));
        self.win.cheats = cheats_open;

        let mut about = self.win.about;
        egui::Window::new(t("About"))
            .id(egui::Id::NULL.with("win_about"))
            .open(&mut about)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .resizable(false)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let (logo, _) =
                        ui.allocate_exact_size(Vec2::new(70.0, 64.0), egui::Sense::hover());
                    widgets::paint_logo(ui.painter(), logo.center(), 30.0);
                    ui.vertical(|ui| {
                        ui.label(RichText::new("Kvarz").size(26.0).strong().color(ACCENT));
                        ui.label(
                            RichText::new(tf("version {0}", &[&env!("CARGO_PKG_VERSION")]))
                                .small()
                                .color(MUTED),
                        );
                    });
                });
                ui.add_space(4.0);
                ui.label(t("A Game Boy Advance emulator written in Rust."));
                ui.label(
                    RichText::new(t(
                        "No-unsafe core · ARM7TDMI · mid-scanline PPU\nDMA · APU · saves · rewind",
                    ))
                    .color(MUTED)
                    .small(),
                );
            });
        self.win.about = about;

        let mut layers = self.win.layers;
        egui::Window::new(t("Picture layers"))
            .id(egui::Id::NULL.with("win_layers"))
            .open(&mut layers)
            .default_pos([90.0, 110.0])
            .resizable(false)
            .show(ctx, |ui| self.layers_ui(ui));
        self.win.layers = layers;

        let need_debug = self.win.cpu || self.win.palette || self.win.tiles;
        let Some(e) = &self.emu else {
            self.win.cpu = false;
            self.win.palette = false;
            self.win.tiles = false;
            return;
        };
        e.shared.debug_on.store(need_debug, Relaxed);
        if need_debug {
            let shared = e.shared.clone();
            debug::show(
                ctx,
                &shared,
                &mut self.debug_view,
                [
                    &mut self.win.cpu,
                    &mut self.win.palette,
                    &mut self.win.tiles,
                ],
            );
        }
    }

    fn layers_ui(&mut self, ui: &mut egui::Ui) {
        ui.label(
            RichText::new(t("Hide PPU layers – for diagnosing graphics"))
                .small()
                .color(MUTED),
        );
        for (name, bit) in [
            (tf("Background BG{0}", &[&0]), 8),
            (tf("Background BG{0}", &[&1]), 9),
            (tf("Background BG{0}", &[&2]), 10),
            (tf("Background BG{0}", &[&3]), 11),
            (t("Sprites (OBJ)").to_owned(), 12),
        ] {
            let mut on = self.layers >> bit & 1 != 0;
            if ui.checkbox(&mut on, &name).changed() {
                self.layers = (self.layers & !(1 << bit)) | (u16::from(on) << bit);
                if let Some(e) = &self.emu {
                    e.shared.layers.store(self.layers, Relaxed);
                }
            }
        }
        if ui.button(t("Show all")).clicked() {
            self.layers = 0x1F00;
            if let Some(e) = &self.emu {
                e.shared.layers.store(self.layers, Relaxed);
            }
        }
    }

    /// The "Controls" window: a list of keys that can be changed (click → press a new key).
    fn controls_ui(&mut self, ui: &mut egui::Ui) {
        ui.set_min_width(380.0);
        ui.label(
            RichText::new(t(
                "Click a key to change it, then press the new key (Esc cancels).",
            ))
            .small()
            .color(MUTED),
        );
        ui.add_space(8.0);
        for (group, (title, range)) in [
            (t("CONSOLE BUTTONS"), 0..Action::CONSOLE_BUTTONS),
            (
                t("EMULATOR SHORTCUTS"),
                Action::CONSOLE_BUTTONS..Action::ALL.len(),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            widgets::caption(ui, title);
            ui.add_space(2.0);
            egui::Grid::new(("key_group", group))
                .spacing([18.0, 6.0])
                .show(ui, |ui| {
                    if group == 0 {
                        // Column headers: keyboard, gamepad (the third column describes the button).
                        for head in [t("KEYBOARD"), t("GAMEPAD")] {
                            ui.label(RichText::new(head).small().color(MUTED));
                        }
                        ui.end_row();
                    }
                    for action in &Action::ALL[range] {
                        let waiting = self.rebinding == Some(*action);
                        let text = if waiting {
                            t("Press a key…").to_owned()
                        } else {
                            self.cfg.keymap.name(*action)
                        };
                        if widgets::key_button(ui, &text, waiting).clicked() {
                            self.rebinding = if waiting { None } else { Some(*action) };
                            self.pad_rebinding = None;
                        }
                        if !input::PadMap::bindable(*action) {
                            ui.label("");
                        } else {
                            let pad_waiting = self.pad_rebinding == Some(*action);
                            let pad_text = if pad_waiting {
                                t("Press pad…").to_owned()
                            } else {
                                self.cfg
                                    .pad
                                    .get(*action)
                                    .map_or("", |b| b.name())
                                    .to_owned()
                            };
                            if widgets::key_button(ui, &pad_text, pad_waiting).clicked() {
                                self.pad_rebinding = if pad_waiting { None } else { Some(*action) };
                                self.rebinding = None;
                            }
                        }
                        ui.label(RichText::new(action.label()).color(theme::TEXT));
                        ui.end_row();
                    }
                });
            ui.add_space(10.0);
        }
        widgets::caption(ui, t("FIXED"));
        ui.add_space(2.0);
        egui::Grid::new("fixed_keys")
            .spacing([18.0, 6.0])
            .show(ui, |ui| {
                for (k, v) in [
                    ("1–9", t("choose save-state slot")),
                    ("Esc", t("leave fullscreen")),
                    ("Ctrl+O", t("open ROM")),
                    ("Shift", t("turbo (hold), in addition to the key above")),
                ] {
                    widgets::keycap(ui, k);
                    ui.label(RichText::new(v).color(theme::TEXT));
                    ui.end_row();
                }
            });
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    !self.cfg.keymap.is_default() || !self.cfg.pad.is_default(),
                    egui::Button::new(t("Reset to defaults")),
                )
                .clicked()
            {
                self.cfg.keymap = Default::default();
                self.cfg.pad = Default::default();
                if let Some(e) = &self.emu
                    && let Ok(mut m) = e.shared.pad_map.lock()
                {
                    *m = self.cfg.pad.clone();
                }
                self.rebinding = None;
                self.pad_rebinding = None;
                self.cfg.save();
            }
            if widgets::primary_button(ui, t("Save keys")).clicked() {
                self.cfg.save();
                self.toast(t("Keys saved"));
            }
        });
        ui.add_space(6.0);
        let names = self
            .learn_pads
            .as_ref()
            .map(|p| p.names())
            .unwrap_or_default();
        ui.label(
            RichText::new(pad_status(&names))
                .small()
                .color(if names.is_empty() { MUTED } else { theme::TEXT }),
        );
        ui.label(
            RichText::new(t(
                "Gamepad: the second column is for your pad. Click it, then press the new button on the pad; Delete leaves a shortcut without one. The left stick always acts as the D-pad.",
            ))
            .small()
            .color(MUTED),
        );
    }

    /// The "Link cable" window: host/guest and the connection state.
    fn link_ui(&mut self, ui: &mut egui::Ui) {
        ui.set_max_width(420.0);
        ui.label(
            RichText::new(t(
                "Play two-player games over the network: one player hosts, the other joins, both with a game running. Experimental – the link adds about one frame of delay.",
            ))
            .small()
            .color(MUTED),
        );
        ui.add_space(8.0);
        let (status, color) = link_status_text(&self.link_state);
        ui.label(RichText::new(status).color(color));
        ui.add_space(8.0);
        if self.emu.is_none() {
            ui.label(RichText::new(t("Load a game to use the link cable")).color(MUTED));
            return;
        }
        let active = !matches!(
            self.link_state,
            emu::LinkEvent::Closed | emu::LinkEvent::Lost(_)
        );
        ui.add_enabled_ui(!active, |ui| {
            ui.horizontal(|ui| {
                ui.label(t("Port"));
                ui.add(egui::TextEdit::singleline(&mut self.link_port).desired_width(60.0));
                if ui.button(t("Host")).clicked() {
                    let port = self.link_port.trim().parse().unwrap_or(link::DEFAULT_PORT);
                    self.send(Cmd::LinkHost(port));
                }
            });
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.link_addr)
                        .hint_text(t("Host address (IP or name)"))
                        .desired_width(200.0),
                );
                if ui
                    .add_enabled(
                        !self.link_addr.trim().is_empty(),
                        egui::Button::new(t("Join")),
                    )
                    .clicked()
                {
                    self.send(Cmd::LinkJoin(self.link_addr.clone()));
                }
            });
        });
        if active && ui.button(t("Disconnect")).clicked() {
            self.send(Cmd::LinkStop);
        }
        ui.add_space(8.0);
        ui.label(
            RichText::new(t(
                "Hosting opens the port to your network – allow Kvarz in the firewall and only connect to people you trust. Turbo and rewind are off while linked.",
            ))
            .small()
            .color(MUTED),
        );
    }

    fn settings_ui(&mut self, ui: &mut egui::Ui) {
        ui.set_min_width(400.0);
        widgets::caption(ui, t("LANGUAGE"));
        widgets::card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(t("Interface language"));
                    ui.label(
                        RichText::new(t("applies immediately and is remembered"))
                            .small()
                            .color(MUTED),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if let Some(l) = language_combo(ui, "settings_language", self.cfg.language) {
                        self.set_language(l);
                    }
                });
            });
        });
        ui.add_space(6.0);
        widgets::caption(ui, t("VIDEO"));
        widgets::card(ui, |ui| {
            widgets::toggle_row(
                ui,
                t("Integer scaling only"),
                Some(t("always a whole multiple of 240×160")),
                &mut self.cfg.integer_scale,
            );
            ui.separator();
            widgets::toggle_row(
                ui,
                t("Smoothing"),
                Some(t("plain linear filter – blurs pixels")),
                &mut self.cfg.smooth,
            );
            ui.separator();
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(t("Display filter"));
                    ui.label(
                        RichText::new(t("drawn when enlarging; screenshots stay unfiltered"))
                            .small()
                            .color(MUTED),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    egui::ComboBox::from_id_salt("display_filter")
                        .selected_text(filter_label(self.cfg.filter))
                        .show_ui(ui, |ui| {
                            for f in Filter::ALL {
                                ui.selectable_value(&mut self.cfg.filter, f, filter_label(f));
                            }
                        });
                });
            });
            ui.separator();
            widgets::toggle_row(
                ui,
                t("Ambient background"),
                Some(t(
                    "colours from the picture instead of black around the game",
                )),
                &mut self.cfg.ambient,
            );
            ui.separator();
            let mut color = self.cfg.color_correction;
            if widgets::toggle_row(
                ui,
                t("LCD colour correction"),
                Some(t("colours like the GBA's screen")),
                &mut color,
            ) {
                self.set_color(color);
            }
            ui.separator();
            let mut blend = self.cfg.frame_blend;
            if widgets::toggle_row(
                ui,
                t("Frame blending"),
                Some(t("imitates LCD ghosting")),
                &mut blend,
            ) {
                self.set_blend(blend);
            }
        });
        ui.add_space(6.0);
        widgets::caption(ui, t("RECORDING"));
        widgets::card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(t("Picture scale"));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    widgets::segmented(
                        ui,
                        &mut self.cfg.record_scale,
                        &[(1, "×1"), (2, "×2"), (3, "×3"), (4, "×4")],
                    );
                });
            });
            ui.label(
                RichText::new(tf(
                    "{0}×{1} px · AVI file in the Videos/Kvarz folder",
                    &[
                        &(WIDTH as u32 * self.cfg.record_scale),
                        &(HEIGHT as u32 * self.cfg.record_scale),
                    ],
                ))
                .small()
                .color(MUTED),
            );
            ui.separator();
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(t("Microphone level"));
                    ui.label(
                        RichText::new(t("switch the microphone on with the button next to Record"))
                            .small()
                            .color(MUTED),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(format!("{:.0}%", self.cfg.mic_gain * 100.0));
                    let mut g = self.cfg.mic_gain;
                    if widgets::volume_bar(ui, 150.0, &mut g, 2.0, false) {
                        self.set_mic_gain(g);
                    }
                });
            });
        });
        ui.add_space(6.0);
        widgets::caption(ui, t("SOUND"));
        widgets::card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(t("Game volume"));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(format!("{:.0}%", self.cfg.volume * 100.0));
                    let mut v = self.cfg.volume;
                    if widgets::volume_bar(ui, 150.0, &mut v, 1.5, self.cfg.muted) {
                        self.set_volume(v);
                    }
                });
            });
            ui.separator();
            let mut muted = self.cfg.muted;
            if widgets::toggle_row(ui, t("Mute"), None, &mut muted) {
                self.set_muted(muted);
            }
        });
        ui.add_space(6.0);
        widgets::caption(ui, t("EMULATION"));
        widgets::card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(t("Turbo speed"));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    widgets::segmented(
                        ui,
                        &mut self.cfg.turbo_speed,
                        &[(2, "×2"), (4, "×4"), (8, "×8"), (16, "×16"), (0, "MAX")],
                    );
                });
            });
            ui.separator();
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(t("BIOS file (optional)"));
                    let text = self
                        .cfg
                        .bios
                        .as_ref()
                        .map(|p| clip(&p.display().to_string(), 30))
                        .unwrap_or_else(|| t("none – the built-in replacement is used").into());
                    ui.label(RichText::new(text).small().color(MUTED));
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if self.cfg.bios.is_some() && ui.button(t("Remove")).clicked() {
                        self.cfg.bios = None;
                    }
                    if ui.button(t("Choose…")).clicked() {
                        self.pick_bios();
                    }
                });
            });
            ui.separator();
            widgets::toggle_row(
                ui,
                t("Skip the logo animation"),
                Some(t(
                    "with a real BIOS; a BIOS change applies when the game is reopened",
                )),
                &mut self.cfg.skip_intro,
            );
        });
        ui.add_space(10.0);
        widgets::caption(ui, t("KEYBOARD"));
        widgets::card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(t("Key bindings"));
                    ui.label(
                        RichText::new(t("remap the console buttons and shortcuts"))
                            .small()
                            .color(MUTED),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(t("Customize…")).clicked() {
                        self.win.help = true;
                    }
                });
            });
        });
        ui.add_space(10.0);
        if widgets::primary_button(ui, t("Save settings")).clicked() {
            self.cfg.save();
            self.toast(t("Settings saved"));
        }
    }

    fn drop_overlay(&self, ctx: &egui::Context) {
        if ctx.input(|i| i.raw.hovered_files.is_empty()) {
            return;
        }
        let screen = ctx.content_rect();
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::unique("drop"),
        ));
        painter.rect_filled(screen, 0.0, Color32::from_black_alpha(190));
        painter.rect_stroke(
            screen.shrink(24.0),
            18.0,
            egui::Stroke::new(3.0, ACCENT),
            egui::StrokeKind::Inside,
        );
        painter.text(
            screen.center(),
            Align2::CENTER_CENTER,
            t("Drop the ROM here"),
            egui::FontId::proportional(32.0),
            ACCENT,
        );
    }

    fn ui_screenshot(&mut self, ctx: &egui::Context) {
        let Some((path, after)) = self.ui_shot.clone() else {
            return;
        };
        self.ui_frames += 1;
        if !self.shot_requested && self.ui_frames >= after {
            self.shot_requested = true;
            let slot = self.shot_slot.clone();
            ctx.request_screenshot(move |img| {
                if let Ok(mut s) = slot.lock() {
                    *s = Some(img);
                }
            });
        }
        let taken = self.shot_slot.lock().ok().and_then(|mut s| s.take());
        if let Some(img) = taken {
            let [w, h] = img.resolution();
            let pixels: Vec<u32> = img
                .pixels()
                .iter()
                .map(|c| (c.r() as u32) << 16 | (c.g() as u32) << 8 | c.b() as u32)
                .collect();
            match std::fs::write(&path, png::encode(&pixels, w, h, 1)) {
                Ok(()) => eprintln!("window screenshot saved: {}", path.display()),
                Err(e) => eprintln!("window screenshot failed: {e}"),
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        ctx.request_repaint();
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.handle_events(&ctx);
        self.keyboard(&ctx);
        for f in ctx.input(|i| i.raw.dropped_files.clone()) {
            let p = f.path().to_path_buf();
            self.open_rom(&ctx, &p);
        }
        self.update_texture(&ctx);

        if ctx.input(|i| i.pointer.delta() != Vec2::ZERO || i.pointer.any_pressed()) {
            self.last_move = Instant::now();
        }
        // In full screen only the picture remains (and the floating bar after mouse movement).
        if !self.fullscreen {
            egui::Panel::top("menu").show(ui, |ui| self.menu_bar(ui));
            egui::Panel::bottom("status")
                .exact_size(34.0)
                .show(ui, |ui| self.status_bar(ui));
            if self.emu.is_some() && self.cfg.show_side_panel {
                egui::Panel::right("side")
                    .exact_size(332.0)
                    .frame(
                        egui::Frame::new()
                            .fill(theme::PANEL)
                            .inner_margin(egui::Margin {
                                left: 20,
                                right: 20,
                                top: 16,
                                bottom: 12,
                            }),
                    )
                    .show(ui, |ui| self.side_panel(ui));
            }
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::BG))
            .show(ui, |ui| {
                if self.emu.is_some() {
                    self.game_view(ui);
                } else {
                    self.welcome(ui);
                }
            });
        if self.fullscreen && self.emu.is_some() {
            self.fullscreen_hud(&ctx);
        }
        self.windows(&ctx);
        self.toasts(&ctx);
        self.drop_overlay(&ctx);
        self.ui_screenshot(&ctx);

        // Window title: game name and FPS.
        let title = match &self.emu {
            Some(e) => format!(
                "Kvarz – {} · {:.0} FPS",
                self.rom_name,
                e.shared.fps10.load(Relaxed) as f32 / 10.0
            ),
            None => "Kvarz".to_owned(),
        };
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.cfg.save();
        self.emu = None; // closes the thread and saves the game's memory
    }
}

fn section(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui)) {
    widgets::caption(ui, title);
    ui.add_space(2.0);
    widgets::card(ui, add);
    ui.add_space(14.0);
}

/// Texture factor for sharp scaling at screen scale `s` (not shrinking):
/// integer scale → no enlargement (pure nearest neighbour), fractional → the nearest larger
/// integer (up to 5×), and the linear filter does the rest.
fn sharp_factor(s: f32) -> (usize, bool) {
    if s <= 1.0 || (s - s.round()).abs() < 0.01 {
        (1, false)
    } else {
        ((s.ceil() as usize).min(5), true)
    }
}

/// Enlarges a `w`×`h` RGBA picture by the integer factor `k` (nearest neighbour).
fn upscale_rgba(rgba: &[u8], w: usize, h: usize, k: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(w * h * k * k * 4);
    let mut row = Vec::with_capacity(w * k * 4);
    for y in 0..h {
        row.clear();
        for px in rgba[y * w * 4..(y + 1) * w * 4].as_chunks::<4>().0 {
            for _ in 0..k {
                row.extend_from_slice(px);
            }
        }
        for _ in 0..k {
            out.extend_from_slice(&row);
        }
    }
    out
}

/// Averages a frame (0x00RRGGBB) to an [`AMBIENT_W`]×[`AMBIENT_H`] grid and returns it as RGBA.
fn ambient_cells(frame: &[u32]) -> Vec<u8> {
    let mut sum = vec![[0u32; 3]; AMBIENT_W * AMBIENT_H];
    for (i, &p) in frame.iter().enumerate().take(WIDTH * HEIGHT) {
        let cell = (i / WIDTH / 10) * AMBIENT_W + (i % WIDTH) / 10;
        sum[cell][0] += p >> 16 & 0xFF;
        sum[cell][1] += p >> 8 & 0xFF;
        sum[cell][2] += p & 0xFF;
    }
    sum.iter()
        .flat_map(|c| {
            [
                (c[0] / 100) as u8,
                (c[1] / 100) as u8,
                (c[2] / 100) as u8,
                255,
            ]
        })
        .collect()
}

/// A pill with a short label in the colour of the state.
fn pill(ui: &mut egui::Ui, text: &str, color: Color32) {
    egui::Frame::new()
        .fill(Color32::from_rgba_unmultiplied(
            color.r(),
            color.g(),
            color.b(),
            34,
        ))
        .stroke(egui::Stroke::new(
            1.0,
            Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 140),
        ))
        .corner_radius(9.0)
        .inner_margin(egui::Margin::symmetric(9, 1))
        .show(ui, |ui| {
            ui.label(RichText::new(text).small().strong().color(color));
        });
}

/// Opens a folder in the system's file manager.
fn open_folder(dir: &Path) {
    let cmd = if cfg!(target_os = "windows") {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let _ = std::process::Command::new(cmd).arg(dir).spawn();
}

/// Directory for recordings: the user's Videos (`Videos/Kvarz`).
fn video_dir() -> PathBuf {
    for var in ["USERPROFILE", "HOME"] {
        if let Some(h) = std::env::var_os(var) {
            return PathBuf::from(h).join("Videos").join("Kvarz");
        }
    }
    PathBuf::from("recordings")
}

/// Directory for screenshots: the user's Pictures, or the current directory if there is none.
fn screenshot_dir() -> PathBuf {
    for var in ["USERPROFILE", "HOME"] {
        if let Some(h) = std::env::var_os(var) {
            let pics = PathBuf::from(h).join("Pictures");
            if pics.is_dir() {
                return pics;
            }
        }
    }
    PathBuf::from(".")
}

/// Text and colour of the cable status line.
fn link_status_text(state: &emu::LinkEvent) -> (String, Color32) {
    use emu::LinkEvent::*;
    match state {
        Closed => (t("Not connected").to_owned(), MUTED),
        Listening(port) => (tf("Waiting for a friend on port {0}…", &[port]), WARN),
        Connecting(addr) => (tf("Connecting to {0}…", &[addr]), WARN),
        Connected(addr, true) => (tf("Connected to {0} (you are the host)", &[addr]), ACCENT),
        Connected(addr, false) => (tf("Connected to {0} (you joined)", &[addr]), ACCENT),
        Lost(why) => (tf("Link lost: {0}", &[why]), ERROR),
    }
}

/// Name of a picture filter in the interface.
fn filter_label(f: Filter) -> &'static str {
    match f {
        Filter::Off => t("None (sharp pixels)"),
        Filter::Scanlines => t("Scanlines"),
        Filter::LcdGrid => t("LCD grid"),
        Filter::Scale2x => t("Scale2x (smooth edges)"),
    }
}

/// Gamepad status line in the Controls window: names of detected controllers, or a hint that none is visible.
fn pad_status(names: &[String]) -> String {
    if names.is_empty() {
        t("No gamepad detected – connect one and it shows up here").to_owned()
    } else {
        tf("Detected: {0}", &[&names.join(", ")])
    }
}

fn format_age(when: SystemTime) -> String {
    match SystemTime::now().duration_since(when) {
        Ok(d) if d.as_secs() < 60 => t("just now").into(),
        Ok(d) if d.as_secs() < 3600 => tf("{0} min ago", &[&(d.as_secs() / 60)]),
        Ok(d) if d.as_secs() < 86400 => tf("{0} h ago", &[&(d.as_secs() / 3600)]),
        Ok(d) => tf("{0} d ago", &[&(d.as_secs() / 86400)]),
        Err(_) => t("in the future").into(),
    }
}

/// Shortens a long path from the left: `…ending`.
/// Shortens text from the end (keeps the beginning), e.g. a game title.
fn ellipsize(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let head: String = s.chars().take(max.saturating_sub(1)).collect();
    format!("{}…", head.trim_end())
}

/// Drop-down list of languages (each labelled with its own name). Returns the new choice if it changed.
fn language_combo(ui: &mut egui::Ui, id: &str, current: Lang) -> Option<Lang> {
    let mut chosen = None;
    egui::ComboBox::from_id_salt(id)
        .selected_text(current.native_name())
        .show_ui(ui, |ui| {
            for l in Lang::ALL {
                if ui.selectable_label(current == l, l.native_name()).clicked() {
                    chosen = Some(l);
                }
            }
        });
    chosen.filter(|l| *l != current)
}

fn clip(s: &str, max: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max {
        s.to_owned()
    } else {
        format!(
            "…{}",
            chars[chars.len() - (max - 1)..].iter().collect::<String>()
        )
    }
}

/// Sensor deflection from a key (out of 1000): clear, but not maximal.
const KEY_TILT: i16 = 700;

/// No button may capture the keyboard: after a click egui gives it focus, and then
/// Space "clicks" it again and Tab jumps between controls instead of turning turbo on. Text
/// fields keep the focus, otherwise one could not type in them.
fn release_focus_from_buttons(ctx: &egui::Context) {
    if let Some(id) = ctx.memory(|m| m.focused())
        && egui::TextEdit::load_state(ctx, id).is_none()
    {
        ctx.memory_mut(|m| m.surrender_focus(id));
    }
}

/// Thumbnail 120×80 (raw RGB) saved next to the state.
fn load_thumb(ctx: &egui::Context, name: &str, path: &Path) -> Option<TextureHandle> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() != emu::THUMB_W * emu::THUMB_H * 3 {
        return None;
    }
    let img = ColorImage::from_rgb([emu::THUMB_W, emu::THUMB_H], &bytes);
    Some(ctx.load_texture(name, img, TextureOptions::LINEAR))
}

#[cfg(test)]
mod tests {
    #[test]
    fn link_status_covers_every_state() {
        use emu::LinkEvent::*;
        assert!(link_status_text(&Closed).0.contains("Not connected"));
        assert!(link_status_text(&Listening(5555)).0.contains("5555"));
        assert!(
            link_status_text(&Connecting("a:1".into()))
                .0
                .contains("a:1")
        );
        assert!(
            link_status_text(&Connected("b:2".into(), true))
                .0
                .contains("host")
        );
        assert!(
            link_status_text(&Connected("b:2".into(), false))
                .0
                .contains("joined")
        );
        assert!(link_status_text(&Lost("boom".into())).0.contains("boom"));
    }

    #[test]
    fn pad_status_lists_names_or_hints() {
        assert!(pad_status(&[]).contains("No gamepad"));
        let two = ["Xbox Controller".to_owned(), "DualSense".to_owned()];
        assert_eq!(pad_status(&two), "Detected: Xbox Controller, DualSense");
    }

    use super::*;

    #[test]
    fn text_fields_keep_focus_and_buttons_lose_it() {
        let ctx = egui::Context::default();
        let mut text = String::new();
        let frame = |events: Vec<egui::Event>, focus_button: bool, text: &mut String| {
            release_focus_from_buttons(&ctx);
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                let field = ui.text_edit_singleline(text);
                let button = ui.button("x");
                if ctx.memory(|m| m.focused()).is_none() {
                    if focus_button {
                        button.request_focus();
                    } else {
                        field.request_focus();
                    }
                }
            });
            output.textures_delta.clear();
        };
        frame(Vec::new(), false, &mut text);
        frame(Vec::new(), false, &mut text);
        frame(vec![egui::Event::Text("ab".into())], false, &mut text);
        assert_eq!(text, "ab");

        ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });
        frame(Vec::new(), true, &mut text);
        assert!(
            ctx.memory(|m| m.focused()).is_some(),
            "the button has focus"
        );
        release_focus_from_buttons(&ctx);
        assert!(ctx.memory(|m| m.focused()).is_none());
    }

    #[test]
    fn sharp_scaling_picks_integer_factor_for_fractional_scales() {
        assert_eq!(sharp_factor(1.0), (1, false));
        assert_eq!(
            sharp_factor(4.0),
            (1, false),
            "integer scale: pure nearest neighbour"
        );
        assert_eq!(
            sharp_factor(6.75),
            (5, true),
            "1080p: enlarge 5×, the rest linearly (limit 5)"
        );
        assert_eq!(sharp_factor(2.4), (3, true));
    }

    #[test]
    fn upscale_repeats_each_pixel() {
        let rgba = [1, 2, 3, 255, 4, 5, 6, 255]; // 2×1
        let big = upscale_rgba(&rgba, 2, 1, 2);
        assert_eq!(big.len(), 4 * 2 * 4);
        assert_eq!(&big[..8], &[1, 2, 3, 255, 1, 2, 3, 255]);
        assert_eq!(&big[16..24], &big[..8], "the second row repeats the first");
    }

    #[test]
    fn ambient_averages_blocks() {
        let mut frame = vec![0u32; WIDTH * HEIGHT];
        for y in 0..10 {
            for x in 0..10 {
                frame[y * WIDTH + x] = 0x00C8_6432; // top left block
            }
        }
        let cells = ambient_cells(&frame);
        assert_eq!(cells.len(), AMBIENT_W * AMBIENT_H * 4);
        assert_eq!(&cells[..4], &[0xC8, 0x64, 0x32, 255]);
        assert_eq!(
            &cells[4..8],
            &[0, 0, 0, 255],
            "the neighbouring block is black"
        );
    }

    #[test]
    fn video_dir_ends_in_kvarz() {
        assert!(video_dir().ends_with("Kvarz") || video_dir().ends_with("recordings"));
    }

    #[test]
    fn ellipsize_keeps_the_head() {
        assert_eq!(ellipsize("Krótki", 10), "Krótki");
        assert_eq!(ellipsize("Pokemon FireRed Version", 10), "Pokemon F…");
    }

    #[test]
    fn clip_keeps_the_tail_of_long_paths() {
        assert_eq!(clip("abc", 10), "abc");
        assert_eq!(clip("0123456789", 5), "…6789");
        assert_eq!(clip("żółćżółć", 4).chars().count(), 4);
    }

    #[test]
    fn age_is_human_readable() {
        let now = SystemTime::now();
        assert_eq!(format_age(now), "just now");
        assert!(format_age(now - Duration::from_secs(300)).contains("min"));
        assert!(format_age(now - Duration::from_secs(7200)).contains(" h ago"));
        assert!(format_age(now - Duration::from_secs(200_000)).contains(" d ago"));
    }
}
