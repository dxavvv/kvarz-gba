//! Wejście z kontrolerów (gilrs) sprowadzone do maski przycisków GBA. Klawiaturę czyta interfejs.
//! Przypisanie przycisków pada jest konfigurowalne ([`PadMap`]); gałka analogowa zawsze działa jak krzyżyk.

use gba_core::gba::key;
use gilrs::ff::{BaseEffect, BaseEffectType, Effect, EffectBuilder, Repeat, Replay, Ticks};
use gilrs::{Axis, Button, Gilrs};

use crate::keymap::Action;

/// Przyciski pada, które można przypisać do przycisków konsoli (nazwy jak w gilrs / SDL).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PadButton {
    South,
    East,
    West,
    North,
    LeftTrigger,
    RightTrigger,
    LeftTrigger2,
    RightTrigger2,
    Select,
    Start,
    Mode,
    LeftThumb,
    RightThumb,
    DPadUp,
    DPadDown,
    DPadLeft,
    DPadRight,
}

impl PadButton {
    pub const ALL: [PadButton; 17] = [
        PadButton::South,
        PadButton::East,
        PadButton::West,
        PadButton::North,
        PadButton::LeftTrigger,
        PadButton::RightTrigger,
        PadButton::LeftTrigger2,
        PadButton::RightTrigger2,
        PadButton::Select,
        PadButton::Start,
        PadButton::Mode,
        PadButton::LeftThumb,
        PadButton::RightThumb,
        PadButton::DPadUp,
        PadButton::DPadDown,
        PadButton::DPadLeft,
        PadButton::DPadRight,
    ];

    /// Nazwa w pliku ustawień i w interfejsie (kierunki jak w układzie Xbox/Nintendo: South = dolny).
    pub fn name(self) -> &'static str {
        match self {
            PadButton::South => "South",
            PadButton::East => "East",
            PadButton::West => "West",
            PadButton::North => "North",
            PadButton::LeftTrigger => "L1",
            PadButton::RightTrigger => "R1",
            PadButton::LeftTrigger2 => "L2",
            PadButton::RightTrigger2 => "R2",
            PadButton::Select => "Select",
            PadButton::Start => "Start",
            PadButton::Mode => "Mode",
            PadButton::LeftThumb => "L3",
            PadButton::RightThumb => "R3",
            PadButton::DPadUp => "D-Up",
            PadButton::DPadDown => "D-Down",
            PadButton::DPadLeft => "D-Left",
            PadButton::DPadRight => "D-Right",
        }
    }

    pub fn from_name(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|b| b.name() == s)
    }

    fn to_gilrs(self) -> Button {
        match self {
            PadButton::South => Button::South,
            PadButton::East => Button::East,
            PadButton::West => Button::West,
            PadButton::North => Button::North,
            PadButton::LeftTrigger => Button::LeftTrigger,
            PadButton::RightTrigger => Button::RightTrigger,
            PadButton::LeftTrigger2 => Button::LeftTrigger2,
            PadButton::RightTrigger2 => Button::RightTrigger2,
            PadButton::Select => Button::Select,
            PadButton::Start => Button::Start,
            PadButton::Mode => Button::Mode,
            PadButton::LeftThumb => Button::LeftThumb,
            PadButton::RightThumb => Button::RightThumb,
            PadButton::DPadUp => Button::DPadUp,
            PadButton::DPadDown => Button::DPadDown,
            PadButton::DPadLeft => Button::DPadLeft,
            PadButton::DPadRight => Button::DPadRight,
        }
    }

    fn from_gilrs(b: Button) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.to_gilrs() == b)
    }

    /// Domyślny przycisk dla przycisku konsoli (układ „nintendowski”: East = A, South = B).
    fn default_for(a: Action) -> PadButton {
        match a {
            Action::Up => PadButton::DPadUp,
            Action::Down => PadButton::DPadDown,
            Action::Left => PadButton::DPadLeft,
            Action::Right => PadButton::DPadRight,
            Action::A => PadButton::East,
            Action::B => PadButton::South,
            Action::L => PadButton::LeftTrigger,
            Action::R => PadButton::RightTrigger,
            Action::Start => PadButton::Start,
            _ => PadButton::Select,
        }
    }
}

/// Skróty emulatora, które można przypisać do pada (mogą też zostać bez przycisku).
pub const PAD_HOTKEYS: [Action; 7] = [
    Action::TurboHold,
    Action::Rewind,
    Action::TurboToggle,
    Action::Pause,
    Action::SaveState,
    Action::LoadState,
    Action::Screenshot,
];

/// Domyślnie zajęte są tylko spusty, których GBA nie ma – reszta mogłaby przeszkadzać w grze.
fn default_hotkey(a: Action) -> Option<PadButton> {
    match a {
        Action::TurboHold => Some(PadButton::RightTrigger2),
        Action::Rewind => Some(PadButton::LeftTrigger2),
        _ => None,
    }
}

/// Przypisanie przycisków pada: 10 przycisków konsoli (kolejność jak `Action::ALL`) i skróty z
/// [`PAD_HOTKEYS`]. Jak przy klawiszach: zajęty przycisk zamienia się miejscami, a każdy przycisk
/// konsoli zawsze coś ma.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PadMap {
    btn: [PadButton; Action::CONSOLE_BUTTONS],
    hot: [Option<PadButton>; PAD_HOTKEYS.len()],
}

impl Default for PadMap {
    fn default() -> Self {
        Self {
            btn: std::array::from_fn(|i| PadButton::default_for(Action::ALL[i])),
            hot: std::array::from_fn(|i| default_hotkey(PAD_HOTKEYS[i])),
        }
    }
}

impl PadMap {
    pub fn get(&self, a: Action) -> Option<PadButton> {
        match (Self::slot(a), Self::hot_slot(a)) {
            (Some(i), _) => Some(self.btn[i]),
            (None, Some(i)) => self.hot[i],
            (None, None) => None,
        }
    }

    /// Czy tę akcję da się przypisać do pada.
    pub fn bindable(a: Action) -> bool {
        Self::slot(a).is_some() || Self::hot_slot(a).is_some()
    }

    /// Indeks przycisku konsoli; `None` dla skrótów emulatora.
    fn slot(a: Action) -> Option<usize> {
        Action::ALL
            .iter()
            .take(Action::CONSOLE_BUTTONS)
            .position(|x| *x == a)
    }

    fn hot_slot(a: Action) -> Option<usize> {
        PAD_HOTKEYS.iter().position(|x| *x == a)
    }

    fn holder(&self, b: PadButton) -> Option<Action> {
        let console = self
            .btn
            .iter()
            .position(|x| *x == b)
            .map(|i| Action::ALL[i]);
        console.or_else(|| {
            let i = self.hot.iter().position(|x| *x == Some(b))?;
            Some(PAD_HOTKEYS[i])
        })
    }

    fn put(&mut self, a: Action, b: Option<PadButton>) {
        if let Some(i) = Self::slot(a) {
            if let Some(b) = b {
                self.btn[i] = b;
            }
        } else if let Some(i) = Self::hot_slot(a) {
            self.hot[i] = b;
        }
    }

    /// Przypisuje przycisk pada; zwraca akcję, z którą się zamienił (jeśli była). `Err` z
    /// właścicielem przycisku oznacza odmowę: pusty skrót nie może zabrać przycisku konsoli,
    /// bo ta zostałaby bez niczego. Dla akcji spoza pada nic nie robi.
    pub fn set(&mut self, a: Action, b: PadButton) -> Result<Option<Action>, Action> {
        if !Self::bindable(a) {
            return Ok(None);
        }
        let old = self.get(a);
        let other = self.holder(b).filter(|o| *o != a);
        if let Some(o) = other {
            if Self::slot(o).is_some() && old.is_none() {
                return Err(o);
            }
            self.put(o, old);
        }
        self.put(a, Some(b));
        Ok(other)
    }

    /// Zostawia skrót bez przycisku (przycisków konsoli nie da się opróżnić).
    pub fn clear(&mut self, a: Action) {
        if let Some(i) = Self::hot_slot(a) {
            self.hot[i] = None;
        }
    }

    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Wiersze `pad_<id>=<przycisk>` do pliku ustawień (tylko zmienione względem domyślnych);
    /// `none` to skrót celowo bez przycisku.
    pub fn to_lines(&self) -> String {
        let mut out = String::new();
        for (i, b) in self.btn.iter().enumerate() {
            let a = Action::ALL[i];
            if *b != PadButton::default_for(a) {
                out += &format!("pad_{}={}\n", a.id(), b.name());
            }
        }
        for (i, b) in self.hot.iter().enumerate() {
            let a = PAD_HOTKEYS[i];
            if *b != default_hotkey(a) {
                out += &format!("pad_{}={}\n", a.id(), b.map_or("none", PadButton::name));
            }
        }
        out
    }

    /// Wczytuje jeden wiersz ustawień; `true`, jeśli rozpoznano.
    pub fn parse_line(&mut self, key: &str, value: &str) -> bool {
        let Some(id) = key.strip_prefix("pad_") else {
            return false;
        };
        let Some(a) = Action::ALL
            .into_iter()
            .find(|a| a.id() == id && Self::bindable(*a))
        else {
            return false;
        };
        if value == "none" {
            self.clear(a);
            return true;
        }
        let Some(b) = PadButton::from_name(value) else {
            return false;
        };
        // Skrót nie może przestawić przycisku konsoli (taki wiersz nie powstaje przy zapisie).
        if Self::hot_slot(a).is_some() && self.holder(b).is_some_and(|o| Self::slot(o).is_some()) {
            return false;
        }
        // Przycisk konsoli ma pierwszeństwo przed skrótem: ustawienia sprzed skrótów na padzie
        // (np. L na L2) mają działać jak dotąd, a skrót po prostu traci przycisk.
        if Self::slot(a).is_some()
            && let Some(o) = self.holder(b)
        {
            self.clear(o);
        }
        let _ = self.set(a, b);
        true
    }

    /// Skrót przypisany do tego przycisku.
    pub fn hotkey_for(&self, b: PadButton) -> Option<Action> {
        let i = self.hot.iter().position(|x| *x == Some(b))?;
        Some(PAD_HOTKEYS[i])
    }

    /// Skróty wciśnięte na padzie: bit `i` = `PAD_HOTKEYS[i]`.
    fn hotkey_mask(&self, pressed: impl Fn(PadButton) -> bool) -> u16 {
        self.hot
            .iter()
            .enumerate()
            .filter(|(_, b)| b.is_some_and(&pressed))
            .fold(0, |acc, (i, _)| acc | 1 << i)
    }

    /// Maska przycisków GBA dla zbioru wciśniętych przycisków pada.
    fn mask(&self, pressed: impl Fn(PadButton) -> bool) -> u16 {
        self.btn
            .iter()
            .enumerate()
            .filter(|(_, b)| pressed(**b))
            .filter_map(|(i, _)| Action::ALL[i].console_bit())
            .fold(0, |acc, bit| acc | bit)
    }
}

/// Martwa strefa gałki analogowej.
const STICK_DEADZONE: f32 = 0.5;
/// Martwa strefa prawej gałki (czujniki ruchu): tu liczy się też małe wychylenie.
const TILT_DEADZONE: f32 = 0.12;

/// Wychylenie gałki jako wartość czujnika w tysięcznych.
fn tilt_amount(v: f32) -> i16 {
    if v.abs() < TILT_DEADZONE {
        0
    } else {
        (v.clamp(-1.0, 1.0) * 1000.0) as i16
    }
}

pub struct Pads {
    gilrs: Option<Gilrs>,
    /// Wibracja kontrolera (silnik w kartridżu: Drill Dozer, WarioWare: Twisted!).
    rumble: Option<Effect>,
    rumble_on: bool,
}

impl Pads {
    pub fn new() -> Self {
        match Gilrs::new() {
            Ok(g) => {
                for (_, pad) in g.gamepads() {
                    eprintln!("gamepad: {}", pad.name());
                }
                Self {
                    gilrs: Some(g),
                    rumble: None,
                    rumble_on: false,
                }
            }
            Err(e) => {
                eprintln!("note: gamepad support unavailable ({e})");
                Self {
                    gilrs: None,
                    rumble: None,
                    rumble_on: false,
                }
            }
        }
    }

    /// Przetwarza zdarzenia (odświeża stany przycisków) i zwraca przyciski naciśnięte od
    /// ostatniego wywołania – z nich biorą się skróty i przypisywanie w ustawieniach.
    pub fn poll(&mut self) -> Vec<PadButton> {
        let mut pressed = Vec::new();
        if let Some(g) = &mut self.gilrs {
            while let Some(ev) = g.next_event() {
                if let gilrs::EventType::ButtonPressed(b, _) = ev.event {
                    pressed.extend(PadButton::from_gilrs(b));
                }
            }
        }
        pressed
    }

    /// Włącza lub wyłącza wibrację na wszystkich kontrolerach, które ją obsługują. Efekt budujemy
    /// przy każdym włączeniu, więc pady podłączone w trakcie gry też zadrżą. Błędy ignorujemy –
    /// brak wibracji nie powinien psuć gry.
    pub fn set_rumble(&mut self, on: bool) {
        if on == self.rumble_on {
            return;
        }
        self.rumble_on = on;
        let Some(g) = &mut self.gilrs else { return };
        if !on {
            if let Some(e) = self.rumble.take() {
                let _ = e.stop();
            }
            return;
        }
        let ids: Vec<_> = g
            .gamepads()
            .filter(|(_, p)| p.is_ff_supported())
            .map(|(id, _)| id)
            .collect();
        if ids.is_empty() {
            return;
        }
        let effect = EffectBuilder::new()
            .add_effect(BaseEffect {
                kind: BaseEffectType::Strong { magnitude: 40_000 },
                scheduling: Replay {
                    play_for: Ticks::from_ms(1000),
                    ..Default::default()
                },
                ..Default::default()
            })
            .repeat(Repeat::Infinitely)
            .gamepads(&ids)
            .finish(g);
        if let Ok(e) = effect {
            let _ = e.play();
            self.rumble = Some(e);
        }
    }

    /// Nazwy podłączonych kontrolerów (do pokazania w ustawieniach).
    pub fn names(&self) -> Vec<String> {
        self.gilrs
            .as_ref()
            .map(|g| g.gamepads().map(|(_, p)| p.name().to_owned()).collect())
            .unwrap_or_default()
    }

    /// Wciśnięte skróty (bity jak w [`PAD_HOTKEYS`]) na którymkolwiek kontrolerze.
    pub fn hotkeys(&self, map: &PadMap) -> u16 {
        let Some(g) = &self.gilrs else { return 0 };
        g.gamepads().fold(0, |acc, (_, pad)| {
            acc | map.hotkey_mask(|b| pad.is_pressed(b.to_gilrs()))
        })
    }

    /// Przechył z prawej gałki (w prawo i w dół dodatnie) – największe wychylenie z padów.
    pub fn tilt(&self) -> (i16, i16) {
        let mut out = (0i16, 0i16);
        if let Some(g) = &self.gilrs {
            for (_, pad) in g.gamepads() {
                let x = tilt_amount(pad.value(Axis::RightStickX));
                // W gilrs góra jest dodatnia, w czujniku – dół.
                let y = tilt_amount(-pad.value(Axis::RightStickY));
                if x.unsigned_abs() > out.0.unsigned_abs() {
                    out.0 = x;
                }
                if y.unsigned_abs() > out.1.unsigned_abs() {
                    out.1 = y;
                }
            }
        }
        out
    }

    /// Łączny stan wszystkich podłączonych kontrolerów (po `poll`).
    pub fn read(&self, map: &PadMap) -> u16 {
        let mut keys = 0;
        if let Some(g) = &self.gilrs {
            for (_, pad) in g.gamepads() {
                keys |= map.mask(|b| pad.is_pressed(b.to_gilrs()));
                let (x, y) = (pad.value(Axis::LeftStickX), pad.value(Axis::LeftStickY));
                if x > STICK_DEADZONE {
                    keys |= key::RIGHT;
                }
                if x < -STICK_DEADZONE {
                    keys |= key::LEFT;
                }
                if y > STICK_DEADZONE {
                    keys |= key::UP;
                }
                if y < -STICK_DEADZONE {
                    keys |= key::DOWN;
                }
            }
        }
        keys
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_layout_is_nintendo_and_unique() {
        let m = PadMap::default();
        assert_eq!(m.get(Action::A), Some(PadButton::East));
        assert_eq!(m.get(Action::B), Some(PadButton::South));
        for (i, a) in Action::ALL.iter().take(10).enumerate() {
            for b in Action::ALL.iter().take(i) {
                assert_ne!(m.get(*a), m.get(*b));
            }
        }
        assert!(m.is_default());
        assert_eq!(m.to_lines(), "");
    }

    #[test]
    fn default_mask_matches_old_hard_coded_layout() {
        let m = PadMap::default();
        let held = |want: PadButton| move |b: PadButton| b == want;
        assert_eq!(m.mask(held(PadButton::East)), key::A);
        assert_eq!(m.mask(held(PadButton::South)), key::B);
        assert_eq!(m.mask(held(PadButton::RightTrigger)), key::R);
        assert_eq!(m.mask(held(PadButton::DPadUp)), key::UP);
        assert_eq!(m.mask(held(PadButton::North)), 0);
        assert_eq!(m.mask(|_| true), 0x3FF);
    }

    #[test]
    fn taking_a_used_button_swaps_the_two_actions() {
        let mut m = PadMap::default();
        assert_eq!(m.set(Action::A, PadButton::South), Ok(Some(Action::B)));
        assert_eq!(m.get(Action::A), Some(PadButton::South));
        assert_eq!(m.get(Action::B), Some(PadButton::East));
        assert_eq!(m.mask(|b| b == PadButton::South), key::A);
    }

    #[test]
    fn free_button_just_replaces_and_unbindable_actions_are_ignored() {
        let mut m = PadMap::default();
        assert_eq!(m.set(Action::A, PadButton::North), Ok(None));
        assert_eq!(m.get(Action::A), Some(PadButton::North));
        assert_eq!(m.set(Action::Reset, PadButton::West), Ok(None));
        assert_eq!(m.get(Action::Reset), None);
        assert!(!PadMap::bindable(Action::Reset));
    }

    #[test]
    fn shortcuts_default_to_the_spare_triggers() {
        let m = PadMap::default();
        assert_eq!(m.get(Action::TurboHold), Some(PadButton::RightTrigger2));
        assert_eq!(m.get(Action::Rewind), Some(PadButton::LeftTrigger2));
        assert_eq!(m.get(Action::SaveState), None);
        let bit = |a| 1u16 << PAD_HOTKEYS.iter().position(|x| *x == a).unwrap();
        assert_eq!(
            m.hotkey_mask(|b| b == PadButton::LeftTrigger2),
            bit(Action::Rewind)
        );
        assert_eq!(m.hotkey_mask(|b| b == PadButton::East), 0);
        assert_eq!(
            m.hotkey_for(PadButton::RightTrigger2),
            Some(Action::TurboHold)
        );
        assert_eq!(m.hotkey_for(PadButton::East), None);
        assert_eq!(m.mask(|b| b == PadButton::LeftTrigger2), 0);
    }

    #[test]
    fn empty_shortcut_cannot_steal_a_console_button() {
        let mut m = PadMap::default();
        assert_eq!(m.set(Action::SaveState, PadButton::East), Err(Action::A));
        assert!(m.is_default());
        // Skrót z przyciskiem zamienia się z konsolą: A dostaje dawny przycisk turbo.
        assert_eq!(
            m.set(Action::TurboHold, PadButton::East),
            Ok(Some(Action::A))
        );
        assert_eq!(m.get(Action::A), Some(PadButton::RightTrigger2));
        assert_eq!(m.get(Action::TurboHold), Some(PadButton::East));
        // Między skrótami wolno też zabierać „na pusto”.
        assert_eq!(
            m.set(Action::Pause, PadButton::LeftTrigger2),
            Ok(Some(Action::Rewind))
        );
        assert_eq!(m.get(Action::Rewind), None);
    }

    #[test]
    fn shortcut_settings_round_trip_and_old_files_keep_their_layout() {
        let mut m = PadMap::default();
        m.set(Action::SaveState, PadButton::North).unwrap();
        m.clear(Action::Rewind);
        m.set(Action::A, PadButton::West).unwrap();
        let mut back = PadMap::default();
        for line in m.to_lines().lines() {
            let (key, value) = line.split_once('=').unwrap();
            assert!(back.parse_line(key, value), "{line}");
        }
        assert_eq!(back, m);

        // Plik sprzed skrótów: L przeniesione na L2 (wtedy wolny).
        let mut old = PadMap::default();
        assert!(old.parse_line("pad_l", "L2"));
        assert_eq!(old.get(Action::L), Some(PadButton::LeftTrigger2));
        assert_eq!(old.get(Action::Rewind), None, "skrót ustępuje");
        assert!(!old.parse_line("pad_reset", "North"));
        assert!(!old.parse_line("pad_save_state", "??"));
    }

    #[test]
    fn round_trips_through_settings_lines() {
        let mut m = PadMap::default();
        m.set(Action::A, PadButton::West).unwrap();
        m.set(Action::L, PadButton::LeftTrigger2).unwrap();
        let mut back = PadMap::default();
        for line in m.to_lines().lines() {
            let (k, v) = line.split_once('=').unwrap();
            assert!(back.parse_line(k, v));
        }
        assert_eq!(back, m);
    }

    #[test]
    fn garbage_lines_are_ignored() {
        let mut m = PadMap::default();
        assert!(!m.parse_line("pad_reset", "South"));
        assert!(!m.parse_line("pad_pause", "South"), "przycisk konsoli");
        assert!(!m.parse_line("pad_rewind", "South"));
        assert!(!m.parse_line("pad_a", "Banana"));
        assert!(!m.parse_line("key_a", "South"));
        assert!(m.is_default());
    }

    #[test]
    fn button_names_round_trip() {
        for b in PadButton::ALL {
            assert_eq!(PadButton::from_name(b.name()), Some(b));
            assert_eq!(PadButton::from_gilrs(b.to_gilrs()), Some(b));
        }
    }

    /// Każdy układ, który da się wyklikać, musi po zapisie i wczytaniu wrócić identyczny.
    #[test]
    fn any_clicked_layout_survives_saving_and_loading() {
        let mut state = 0x9E37_79B9u32;
        let mut next = move |n: usize| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as usize % n
        };
        let actions: Vec<Action> = Action::ALL
            .into_iter()
            .filter(|a| PadMap::bindable(*a))
            .collect();
        for round in 0..20_000 {
            let mut map = PadMap::default();
            for _ in 0..next(30) + 1 {
                let a = actions[next(actions.len())];
                if next(5) == 0 {
                    map.clear(a);
                } else {
                    let _ = map.set(a, PadButton::ALL[next(PadButton::ALL.len())]);
                }
            }
            let text = map.to_lines();
            let mut loaded = PadMap::default();
            for line in text.lines() {
                let (key, value) = line.split_once('=').unwrap();
                loaded.parse_line(key, value);
            }
            assert_eq!(loaded, map, "runda {round}:\n{text}");
        }
    }
}
