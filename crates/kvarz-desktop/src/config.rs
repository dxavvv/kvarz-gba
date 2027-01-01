//! Frontend settings saved between runs (a simple `key=value` format).

use std::path::PathBuf;

use crate::i18n::Lang;
use crate::input::PadMap;
use crate::keymap::Keymap;
use crate::video::Filter;

/// Maximum length of the list of recently opened games.
pub const RECENT_MAX: usize = 8;

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub recent: Vec<PathBuf>,
    pub color_correction: bool,
    pub frame_blend: bool,
    /// Integer scaling (sharp pixels) instead of fitting to the window.
    pub integer_scale: bool,
    /// Linear filter instead of nearest neighbour.
    pub smooth: bool,
    pub filter: Filter,
    pub volume: f32,
    pub muted: bool,
    /// Turbo speed multiplier (2, 4, 8, 16); 0 = no limit.
    pub turbo_speed: u32,
    pub show_side_panel: bool,
    /// Background outside the game picture: blurred colours from the picture instead of black.
    pub ambient: bool,
    /// Magnification of the picture in recordings (integer, 1–6).
    pub record_scale: u32,
    /// Microphone gain in recordings (0–2, 1 = unchanged). The microphone is always off after a start.
    pub mic_gain: f32,
    /// Brightness for the solar sensor (Boktai), 0..=10.
    pub light_level: u8,
    pub bios: Option<PathBuf>,
    pub skip_intro: bool,
    /// Key assignments (GBA buttons and shortcuts).
    pub keymap: Keymap,
    pub pad: PadMap,
    /// Interface language (English by default).
    pub language: Lang,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            recent: Vec::new(),
            color_correction: true,
            frame_blend: false,
            integer_scale: false,
            smooth: false,
            filter: Filter::Off,
            volume: 1.0,
            muted: false,
            turbo_speed: 4,
            show_side_panel: true,
            ambient: true,
            record_scale: 3,
            mic_gain: 1.0,
            light_level: 5,
            bios: None,
            skip_intro: true,
            keymap: Keymap::default(),
            pad: PadMap::default(),
            language: Lang::default(),
        }
    }
}

impl Config {
    /// Settings directory: `%APPDATA%\Kvarz`, `~/.config/kvarz` or the current directory.
    pub fn dir() -> PathBuf {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            return PathBuf::from(appdata).join("Kvarz");
        }
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
            return PathBuf::from(xdg).join("kvarz");
        }
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(".config").join("kvarz");
        }
        PathBuf::from(".")
    }

    fn path() -> PathBuf {
        Self::dir().join("kvarz.ini")
    }

    pub fn load() -> Self {
        std::fs::read_to_string(Self::path())
            .map(|t| Self::parse(&t))
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let dir = Self::dir();
        if std::fs::create_dir_all(&dir).is_ok() {
            let _ = std::fs::write(Self::path(), self.to_text());
        }
    }

    pub fn parse(text: &str) -> Self {
        let mut c = Self::default();
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let (key, value) = (key.trim(), value.trim());
            let flag = || value == "1";
            match key {
                "recent" if !value.is_empty() => c.recent.push(PathBuf::from(value)),
                "color_correction" => c.color_correction = flag(),
                "frame_blend" => c.frame_blend = flag(),
                "integer_scale" => c.integer_scale = flag(),
                "smooth" => c.smooth = flag(),
                "filter" => c.filter = Filter::from_code(value).unwrap_or_default(),
                "muted" => c.muted = flag(),
                "show_side_panel" => c.show_side_panel = flag(),
                "skip_intro" => c.skip_intro = flag(),
                "ambient" => c.ambient = flag(),
                "mic_gain" => c.mic_gain = value.parse().unwrap_or(1.0f32).clamp(0.0, 2.0),
                "record_scale" => c.record_scale = value.parse().unwrap_or(3u32).clamp(1, 6),
                "volume" => c.volume = value.parse().unwrap_or(1.0f32).clamp(0.0, 1.5),
                "turbo_speed" => c.turbo_speed = value.parse().unwrap_or(4u32).min(16),
                "light_level" => {
                    c.light_level = value.parse().unwrap_or(5u8).min(gba_core::gpio::MAX_LIGHT);
                }
                "bios" if !value.is_empty() => c.bios = Some(PathBuf::from(value)),
                "language" => c.language = Lang::from_code(value).unwrap_or_default(),
                _ => {
                    if !c.keymap.parse_line(key, value) {
                        c.pad.parse_line(key, value);
                    }
                }
            }
        }
        c.recent.truncate(RECENT_MAX);
        c
    }

    pub fn to_text(&self) -> String {
        let b = |v: bool| if v { 1 } else { 0 };
        let mut out = String::new();
        for r in &self.recent {
            out += &format!("recent={}\n", r.display());
        }
        out += &format!(
            "color_correction={}\nframe_blend={}\ninteger_scale={}\nsmooth={}\n",
            b(self.color_correction),
            b(self.frame_blend),
            b(self.integer_scale),
            b(self.smooth)
        );
        out += &format!(
            "volume={}\nmuted={}\nturbo_speed={}\nshow_side_panel={}\nskip_intro={}\n",
            self.volume,
            b(self.muted),
            self.turbo_speed,
            b(self.show_side_panel),
            b(self.skip_intro)
        );
        out += &format!(
            "ambient={}\nrecord_scale={}\nmic_gain={}\n",
            b(self.ambient),
            self.record_scale,
            self.mic_gain
        );
        out += &format!("light_level={}\n", self.light_level);
        if let Some(bios) = &self.bios {
            out += &format!("bios={}\n", bios.display());
        }
        out += &format!("language={}\n", self.language.code());
        out += &format!("filter={}\n", self.filter.code());
        out += &self.keymap.to_lines();
        out += &self.pad.to_lines();
        out
    }

    /// Puts a game at the top of the recent list (without duplicates).
    pub fn remember(&mut self, path: &std::path::Path) {
        self.recent.retain(|p| p != path);
        self.recent.insert(0, path.to_path_buf());
        self.recent.truncate(RECENT_MAX);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_round_trips_through_text() {
        let mut c = Config {
            volume: 0.5,
            turbo_speed: 8,
            light_level: 9,
            integer_scale: true,
            muted: true,
            ambient: false,
            record_scale: 4,
            mic_gain: 0.75,
            language: Lang::Pl,
            ..Config::default()
        };
        c.remember(std::path::Path::new("a.gba"));
        c.remember(std::path::Path::new("b.gba"));
        c.bios = Some("bios.bin".into());
        assert_eq!(Config::parse(&c.to_text()), c);
    }

    #[test]
    fn display_filter_is_saved_and_unknown_values_fall_back() {
        let c = Config {
            filter: Filter::Scanlines,
            ..Config::default()
        };
        assert_eq!(Config::parse(&c.to_text()).filter, Filter::Scanlines);
        assert_eq!(Config::parse("filter=xbr\n").filter, Filter::Off);
    }

    #[test]
    fn pad_bindings_are_saved_and_restored() {
        use crate::input::PadButton;
        use crate::keymap::Action;
        let mut c = Config::default();
        assert!(!c.to_text().contains("pad_"), "defaults are not written");
        c.pad.set(Action::A, PadButton::North).unwrap();
        let back = Config::parse(&c.to_text());
        assert_eq!(back.pad.get(Action::A), Some(PadButton::North));
        assert_eq!(back.pad, c.pad);
        assert!(
            back.keymap.is_default(),
            "pad lines must not leak into keys"
        );
    }

    #[test]
    fn key_bindings_are_saved_and_restored() {
        use crate::keymap::Action;
        use eframe::egui::Key;
        let mut c = Config::default();
        assert!(!c.to_text().contains("key_"), "defaults are not written");
        c.keymap.set(Action::Start, Key::Q);
        let back = Config::parse(&c.to_text());
        assert_eq!(back.keymap.get(Action::Start), Key::Q);
        assert_eq!(back.keymap, c.keymap);
    }

    #[test]
    fn recent_list_is_deduplicated_and_capped() {
        let mut c = Config::default();
        for i in 0..20 {
            c.remember(std::path::Path::new(&format!("{i}.gba")));
        }
        c.remember(std::path::Path::new("15.gba"));
        assert_eq!(c.recent.len(), RECENT_MAX);
        assert_eq!(c.recent[0], PathBuf::from("15.gba"));
        assert_eq!(
            c.recent
                .iter()
                .filter(|p| p.as_path() == std::path::Path::new("15.gba"))
                .count(),
            1
        );
    }

    #[test]
    fn garbage_lines_and_bad_numbers_fall_back_to_defaults() {
        let c = Config::parse("garbage\nvolume=abc\nturbo_speed=999\n");
        assert_eq!(c.volume, 1.0);
        assert_eq!(c.turbo_speed, 16);
        assert_eq!(
            Config::parse("turbo_speed=0").turbo_speed,
            0,
            "0 = turbo without a limit"
        );
        assert_eq!(Config::parse("record_scale=99").record_scale, 6);
        assert_eq!(Config::parse("record_scale=0").record_scale, 1);
        assert_eq!(Config::parse("mic_gain=50").mic_gain, 2.0);
        assert_eq!(Config::parse("mic_gain=abc").mic_gain, 1.0);
    }
}
