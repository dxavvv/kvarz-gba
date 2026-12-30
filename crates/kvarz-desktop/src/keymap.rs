//! Przypisanie klawiszy: każdej akcji (przyciski GBA i skróty emulatora) odpowiada dokładnie jeden
//! klawisz. Przypisanie klawisza już zajętego zamienia je miejscami, więc nigdy nie powstaje
//! konflikt ani akcja bez klawisza. Zapis w pliku ustawień: `key_<id>=<nazwa klawisza egui>`.

use eframe::egui::Key;
use gba_core::gba::key;

use crate::i18n::t;

/// Akcja, do której można przypisać klawisz.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    // Przyciski konsoli.
    Up,
    Down,
    Left,
    Right,
    A,
    B,
    L,
    R,
    Start,
    Select,
    // Skróty emulatora.
    Pause,
    FrameAdvance,
    Reset,
    SaveState,
    LoadState,
    Screenshot,
    Record,
    Mic,
    Fullscreen,
    SidePanel,
    ColorCorrection,
    FrameBlend,
    Mute,
    Cheats,
    TurboToggle,
    TurboHold,
    Rewind,
    // Czujniki w kartridżu (żyroskop, przechyłomierz, światło).
    TiltLeft,
    TiltRight,
    TiltUp,
    TiltDown,
    LightDown,
    LightUp,
}

impl Action {
    pub const ALL: [Action; 33] = [
        Action::Up,
        Action::Down,
        Action::Left,
        Action::Right,
        Action::A,
        Action::B,
        Action::L,
        Action::R,
        Action::Start,
        Action::Select,
        Action::Pause,
        Action::FrameAdvance,
        Action::Reset,
        Action::SaveState,
        Action::LoadState,
        Action::Screenshot,
        Action::Record,
        Action::Mic,
        Action::Fullscreen,
        Action::SidePanel,
        Action::ColorCorrection,
        Action::FrameBlend,
        Action::Mute,
        Action::Cheats,
        Action::TurboToggle,
        Action::TurboHold,
        Action::Rewind,
        Action::TiltLeft,
        Action::TiltRight,
        Action::TiltUp,
        Action::TiltDown,
        Action::LightDown,
        Action::LightUp,
    ];

    /// Pierwsze 10 akcji to przyciski konsoli, reszta to skróty emulatora.
    pub const CONSOLE_BUTTONS: usize = 10;

    fn index(self) -> usize {
        Self::ALL.iter().position(|a| *a == self).unwrap_or(0)
    }

    /// Nazwa pokazywana w ustawieniach i pomocy.
    pub fn label(self) -> &'static str {
        match self {
            Action::Up => t("D-pad up"),
            Action::Down => t("D-pad down"),
            Action::Left => t("D-pad left"),
            Action::Right => t("D-pad right"),
            Action::A => t("A button"),
            Action::B => t("B button"),
            Action::L => t("L button"),
            Action::R => t("R button"),
            Action::Start => t("Start"),
            Action::Select => t("Select"),
            Action::Pause => t("Pause / resume"),
            Action::FrameAdvance => t("Frame advance (while paused)"),
            Action::Reset => t("Reset"),
            Action::SaveState => t("Save state"),
            Action::LoadState => t("Load state"),
            Action::Screenshot => t("Screenshot"),
            Action::Record => t("Start / stop recording"),
            Action::Mic => t("Microphone on / muted"),
            Action::Fullscreen => t("Fullscreen"),
            Action::SidePanel => t("Side panel"),
            Action::ColorCorrection => t("LCD colour correction"),
            Action::FrameBlend => t("Frame blending"),
            Action::Mute => t("Mute sound"),
            Action::Cheats => t("Cheats on / off"),
            Action::TurboToggle => t("Turbo (toggle)"),
            Action::TurboHold => t("Turbo (hold)"),
            Action::Rewind => t("Rewind (hold)"),
            Action::TiltLeft => t("Tilt / rotate left"),
            Action::TiltRight => t("Tilt / rotate right"),
            Action::TiltUp => t("Tilt up"),
            Action::TiltDown => t("Tilt down"),
            Action::LightDown => t("Less sunlight"),
            Action::LightUp => t("More sunlight"),
        }
    }

    /// Stały identyfikator w pliku ustawień.
    pub(crate) fn id(self) -> &'static str {
        match self {
            Action::Up => "up",
            Action::Down => "down",
            Action::Left => "left",
            Action::Right => "right",
            Action::A => "a",
            Action::B => "b",
            Action::L => "l",
            Action::R => "r",
            Action::Start => "start",
            Action::Select => "select",
            Action::Pause => "pause",
            Action::FrameAdvance => "frame_advance",
            Action::Reset => "reset",
            Action::SaveState => "save_state",
            Action::LoadState => "load_state",
            Action::Screenshot => "screenshot",
            Action::Record => "record",
            Action::Mic => "mic",
            Action::Fullscreen => "fullscreen",
            Action::SidePanel => "side_panel",
            Action::ColorCorrection => "color_correction",
            Action::FrameBlend => "frame_blend",
            Action::Mute => "mute",
            Action::Cheats => "cheats",
            Action::TurboToggle => "turbo_toggle",
            Action::TurboHold => "turbo_hold",
            Action::Rewind => "rewind",
            Action::TiltLeft => "tilt_left",
            Action::TiltRight => "tilt_right",
            Action::TiltUp => "tilt_up",
            Action::TiltDown => "tilt_down",
            Action::LightDown => "light_down",
            Action::LightUp => "light_up",
        }
    }

    pub fn default_key(self) -> Key {
        match self {
            Action::Up => Key::ArrowUp,
            Action::Down => Key::ArrowDown,
            Action::Left => Key::ArrowLeft,
            Action::Right => Key::ArrowRight,
            Action::A => Key::X,
            Action::B => Key::Z,
            Action::L => Key::A,
            Action::R => Key::S,
            Action::Start => Key::Enter,
            Action::Select => Key::Backspace,
            Action::Pause => Key::P,
            Action::FrameAdvance => Key::N,
            Action::Reset => Key::F2,
            Action::SaveState => Key::F5,
            Action::LoadState => Key::F9,
            Action::Screenshot => Key::F12,
            Action::Record => Key::F8,
            Action::Mic => Key::F7,
            Action::Fullscreen => Key::F11,
            Action::SidePanel => Key::F1,
            Action::ColorCorrection => Key::C,
            Action::FrameBlend => Key::B,
            Action::Mute => Key::M,
            Action::Cheats => Key::F3,
            Action::TurboToggle => Key::Space,
            Action::TurboHold => Key::Tab,
            Action::Rewind => Key::R,
            Action::TiltLeft => Key::J,
            Action::TiltRight => Key::L,
            Action::TiltUp => Key::I,
            Action::TiltDown => Key::K,
            Action::LightDown => Key::OpenBracket,
            Action::LightUp => Key::CloseBracket,
        }
    }

    /// Bit przycisku GBA (`None` dla skrótów emulatora).
    pub fn console_bit(self) -> Option<u16> {
        Some(match self {
            Action::Up => key::UP,
            Action::Down => key::DOWN,
            Action::Left => key::LEFT,
            Action::Right => key::RIGHT,
            Action::A => key::A,
            Action::B => key::B,
            Action::L => key::L,
            Action::R => key::R,
            Action::Start => key::START,
            Action::Select => key::SELECT,
            _ => return None,
        })
    }
}

/// Klawisze zarezerwowane na stałe: wybór slotu 1–9, Esc (wyjście z pełnego ekranu / anulowanie)
/// i Ctrl+O. Nie można ich przypisać do akcji.
pub fn is_reserved(k: Key) -> bool {
    matches!(
        k,
        Key::Escape
            | Key::Num1
            | Key::Num2
            | Key::Num3
            | Key::Num4
            | Key::Num5
            | Key::Num6
            | Key::Num7
            | Key::Num8
            | Key::Num9
    )
}

/// Czytelna nazwa klawisza do pokazania w interfejsie.
pub fn key_name(k: Key) -> String {
    match k {
        Key::ArrowUp => "Up".into(),
        Key::ArrowDown => "Down".into(),
        Key::ArrowLeft => "Left".into(),
        Key::ArrowRight => "Right".into(),
        Key::Escape => "Esc".into(),
        Key::OpenBracket => "[".into(),
        Key::CloseBracket => "]".into(),
        other => other.name().to_owned(),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Keymap {
    keys: [Key; Action::ALL.len()],
}

impl Default for Keymap {
    fn default() -> Self {
        Self {
            keys: Action::ALL.map(Action::default_key),
        }
    }
}

impl Keymap {
    pub fn get(&self, a: Action) -> Key {
        self.keys[a.index()]
    }

    /// Nazwa klawisza przypisanego do akcji (do podpowiedzi).
    pub fn name(&self, a: Action) -> String {
        key_name(self.get(a))
    }

    /// Przypisuje klawisz; jeśli był zajęty, tamta akcja dostaje poprzedni klawisz tej.
    /// Zwraca `false` dla klawiszy zarezerwowanych (nic się nie zmienia).
    pub fn set(&mut self, a: Action, k: Key) -> bool {
        if is_reserved(k) {
            return false;
        }
        let old = self.keys[a.index()];
        if let Some(other) = Action::ALL.iter().find(|o| **o != a && self.get(**o) == k) {
            self.keys[other.index()] = old;
        }
        self.keys[a.index()] = k;
        true
    }

    /// Akcja, która ma przypisany ten klawisz.
    pub fn action_for(&self, k: Key) -> Option<Action> {
        Action::ALL.iter().copied().find(|a| self.get(*a) == k)
    }

    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Wiersze `key_<id>=<klawisz>` do pliku ustawień (tylko zmienione względem domyślnych).
    pub fn to_lines(&self) -> String {
        let mut out = String::new();
        for a in Action::ALL {
            if self.get(a) != a.default_key() {
                out += &format!("key_{}={}\n", a.id(), self.get(a).name());
            }
        }
        out
    }

    /// Wczytuje jeden wiersz ustawień; zwraca `true`, jeśli rozpoznano i zastosowano.
    pub fn parse_line(&mut self, key: &str, value: &str) -> bool {
        let Some(id) = key.strip_prefix("key_") else {
            return false;
        };
        let (Some(a), Some(k)) = (
            Action::ALL.iter().copied().find(|a| a.id() == id),
            Key::from_name(value),
        ) else {
            return false;
        };
        self.set(a, k)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_unique_and_unreserved() {
        let m = Keymap::default();
        for a in Action::ALL {
            assert!(!is_reserved(m.get(a)), "{a:?} uses a reserved key");
            assert_eq!(m.action_for(m.get(a)), Some(a), "{a:?} shares its key");
        }
    }

    #[test]
    fn first_ten_actions_are_the_console_buttons() {
        for (i, a) in Action::ALL.iter().enumerate() {
            assert_eq!(a.console_bit().is_some(), i < Action::CONSOLE_BUTTONS);
        }
    }

    #[test]
    fn taking_a_used_key_swaps_the_two_actions() {
        let mut m = Keymap::default();
        assert!(m.set(Action::A, Key::Z)); // Z należało do B
        assert_eq!(m.get(Action::A), Key::Z);
        assert_eq!(m.get(Action::B), Key::X);
    }

    #[test]
    fn reserved_keys_are_refused() {
        let mut m = Keymap::default();
        assert!(!m.set(Action::A, Key::Escape));
        assert!(!m.set(Action::A, Key::Num5));
        assert_eq!(m, Keymap::default());
    }

    #[test]
    fn round_trips_through_settings_lines() {
        let mut m = Keymap::default();
        m.set(Action::Start, Key::Q);
        m.set(Action::Pause, Key::F10);
        let text = m.to_lines();
        let mut back = Keymap::default();
        for line in text.lines() {
            let (k, v) = line.split_once('=').unwrap();
            assert!(back.parse_line(k, v));
        }
        assert_eq!(back, m);
        assert_eq!(Keymap::default().to_lines(), "");
    }

    #[test]
    fn garbage_lines_are_ignored() {
        let mut m = Keymap::default();
        assert!(!m.parse_line("key_nonsense", "Q"));
        assert!(!m.parse_line("key_a", "NoSuchKey"));
        assert!(!m.parse_line("volume", "1"));
        assert!(m.is_default());
    }

    #[test]
    fn names_are_readable() {
        assert_eq!(key_name(Key::ArrowUp), "Up");
        assert_eq!(key_name(Key::F5), "F5");
        assert_eq!(key_name(Key::X), "X");
    }
}
