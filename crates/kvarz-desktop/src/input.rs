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

    /// Kod do przekazania między wątkami: 0 = brak, inaczej indeks w `ALL` + 1.
    pub fn code(self) -> u8 {
        Self::ALL
            .iter()
            .position(|b| *b == self)
            .map_or(0, |i| i as u8 + 1)
    }

    pub fn from_code(c: u8) -> Option<Self> {
        usize::from(c)
            .checked_sub(1)
            .and_then(|i| Self::ALL.get(i).copied())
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

/// Przypisanie przycisków pada do 10 przycisków konsoli (kolejność jak `Action::ALL`).
/// Jak przy klawiszach: zajęty przycisk zamienia się miejscami, więc nic nie zostaje bez przypisania.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PadMap {
    btn: [PadButton; Action::CONSOLE_BUTTONS],
}

impl Default for PadMap {
    fn default() -> Self {
        Self {
            btn: std::array::from_fn(|i| PadButton::default_for(Action::ALL[i])),
        }
    }
}

impl PadMap {
    pub fn get(&self, a: Action) -> Option<PadButton> {
        Self::slot(a).map(|i| self.btn[i])
    }

    /// Indeks przycisku konsoli; `None` dla skrótów emulatora (te nie mają odpowiednika na padzie).
    fn slot(a: Action) -> Option<usize> {
        Action::ALL
            .iter()
            .take(Action::CONSOLE_BUTTONS)
            .position(|x| *x == a)
    }

    /// Przypisuje przycisk pada; zwraca akcję, z którą się zamienił (jeśli była).
    /// Dla skrótów emulatora nic nie robi.
    pub fn set(&mut self, a: Action, b: PadButton) -> Option<Action> {
        let i = Self::slot(a)?;
        let old = self.btn[i];
        let other = (0..self.btn.len()).find(|j| *j != i && self.btn[*j] == b);
        if let Some(j) = other {
            self.btn[j] = old;
        }
        self.btn[i] = b;
        other.map(|j| Action::ALL[j])
    }

    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Wiersze `pad_<id>=<przycisk>` do pliku ustawień (tylko zmienione względem domyślnych).
    pub fn to_lines(&self) -> String {
        let mut out = String::new();
        for (i, b) in self.btn.iter().enumerate() {
            let a = Action::ALL[i];
            if *b != PadButton::default_for(a) {
                out += &format!("pad_{}={}\n", a.id(), b.name());
            }
        }
        out
    }

    /// Wczytuje jeden wiersz ustawień; `true`, jeśli rozpoznano.
    pub fn parse_line(&mut self, key: &str, value: &str) -> bool {
        let Some(id) = key.strip_prefix("pad_") else {
            return false;
        };
        let (Some(a), Some(b)) = (
            Action::ALL
                .iter()
                .take(Action::CONSOLE_BUTTONS)
                .copied()
                .find(|a| a.id() == id),
            PadButton::from_name(value),
        ) else {
            return false;
        };
        self.set(a, b);
        true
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

    /// Przetwarza zdarzenia (odświeża stany przycisków) i zwraca ostatnio wciśnięty przycisk –
    /// z tego korzysta przypisywanie przycisków w ustawieniach.
    pub fn poll(&mut self) -> Option<PadButton> {
        let g = self.gilrs.as_mut()?;
        let mut last = None;
        while let Some(ev) = g.next_event() {
            if let gilrs::EventType::ButtonPressed(b, _) = ev.event {
                last = PadButton::from_gilrs(b).or(last);
            }
        }
        last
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
        assert_eq!(m.set(Action::A, PadButton::South), Some(Action::B));
        assert_eq!(m.get(Action::A), Some(PadButton::South));
        assert_eq!(m.get(Action::B), Some(PadButton::East));
        assert_eq!(m.mask(|b| b == PadButton::South), key::A);
    }

    #[test]
    fn free_button_just_replaces_and_shortcuts_are_ignored() {
        let mut m = PadMap::default();
        assert_eq!(m.set(Action::A, PadButton::North), None);
        assert_eq!(m.get(Action::A), Some(PadButton::North));
        assert_eq!(m.set(Action::Pause, PadButton::North), None);
        assert_eq!(m.get(Action::Pause), None);
    }

    #[test]
    fn round_trips_through_settings_lines() {
        let mut m = PadMap::default();
        m.set(Action::A, PadButton::West);
        m.set(Action::L, PadButton::LeftTrigger2);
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
        assert!(!m.parse_line("pad_pause", "South"));
        assert!(!m.parse_line("pad_a", "Banana"));
        assert!(!m.parse_line("key_a", "South"));
        assert!(m.is_default());
    }

    #[test]
    fn button_names_and_codes_round_trip() {
        for b in PadButton::ALL {
            assert_eq!(PadButton::from_name(b.name()), Some(b));
            assert_eq!(PadButton::from_code(b.code()), Some(b));
            assert_eq!(PadButton::from_gilrs(b.to_gilrs()), Some(b));
        }
        assert_eq!(PadButton::from_code(0), None);
        assert_eq!(PadButton::from_code(200), None);
    }
}
