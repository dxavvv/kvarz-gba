//! Input from controllers (gilrs) reduced to a mask of GBA buttons. The interface reads the keyboard.
//! Gamepad buttons can be reassigned ([`PadMap`]); the analogue stick always works as the D-pad.

use gba_core::gba::key;
use gilrs::ff::{BaseEffect, BaseEffectType, Effect, EffectBuilder, Repeat, Replay, Ticks};
use gilrs::{Axis, Button, Gilrs};

use crate::keymap::Action;

/// Gamepad buttons that can be assigned to console buttons (names as in gilrs / SDL).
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

    /// Name in the settings file and the interface (directions as on Xbox/Nintendo layouts: South = bottom).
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

    /// Default button for a console button ("Nintendo" layout: East = A, South = B).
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

/// Emulator shortcuts that can be assigned to the gamepad (they may also have no button).
pub const PAD_HOTKEYS: [Action; 7] = [
    Action::TurboHold,
    Action::Rewind,
    Action::TurboToggle,
    Action::Pause,
    Action::SaveState,
    Action::LoadState,
    Action::Screenshot,
];

/// By default only the triggers are used, which the GBA does not have; the others could disturb play.
fn default_hotkey(a: Action) -> Option<PadButton> {
    match a {
        Action::TurboHold => Some(PadButton::RightTrigger2),
        Action::Rewind => Some(PadButton::LeftTrigger2),
        _ => None,
    }
}

/// Gamepad button assignment: 10 console buttons (order as in `Action::ALL`) and the shortcuts from
/// [`PAD_HOTKEYS`]. As with keys, a button already in use is swapped, and every console
/// button always has something.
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

    /// Whether this action can be assigned to the gamepad.
    pub fn bindable(a: Action) -> bool {
        Self::slot(a).is_some() || Self::hot_slot(a).is_some()
    }

    /// Index of the console button; `None` for emulator shortcuts.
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

    /// Assigns a gamepad button; returns the action it was swapped with (if any). `Err` with the
    /// button's owner means a refusal: an empty shortcut cannot take a console button's assignment,
    /// because that one would be left with nothing. Does nothing for actions that are not for the gamepad.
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

    /// Leaves a shortcut without a button (console buttons cannot be emptied).
    pub fn clear(&mut self, a: Action) {
        if let Some(i) = Self::hot_slot(a) {
            self.hot[i] = None;
        }
    }

    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Lines `pad_<id>=<button>` for the settings file (only those changed from the default);
    /// `none` is a shortcut deliberately left without a button.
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

    /// Reads one line of the settings; `true` if it was recognised.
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
        // A shortcut cannot displace a console button (such a line is never produced on saving).
        if Self::hot_slot(a).is_some() && self.holder(b).is_some_and(|o| Self::slot(o).is_some()) {
            return false;
        }
        // A console button takes precedence over a shortcut: settings from before gamepad shortcuts
        // (e.g. L on L2) are to work as before, and the shortcut simply loses its button.
        if Self::slot(a).is_some()
            && let Some(o) = self.holder(b)
        {
            self.clear(o);
        }
        let _ = self.set(a, b);
        true
    }

    /// The shortcut assigned to this button.
    pub fn hotkey_for(&self, b: PadButton) -> Option<Action> {
        let i = self.hot.iter().position(|x| *x == Some(b))?;
        Some(PAD_HOTKEYS[i])
    }

    /// Shortcuts pressed on the gamepad: bit `i` = `PAD_HOTKEYS[i]`.
    fn hotkey_mask(&self, pressed: impl Fn(PadButton) -> bool) -> u16 {
        self.hot
            .iter()
            .enumerate()
            .filter(|(_, b)| b.is_some_and(&pressed))
            .fold(0, |acc, (i, _)| acc | 1 << i)
    }

    /// Mask of GBA buttons for a set of pressed gamepad buttons.
    fn mask(&self, pressed: impl Fn(PadButton) -> bool) -> u16 {
        self.btn
            .iter()
            .enumerate()
            .filter(|(_, b)| pressed(**b))
            .filter_map(|(i, _)| Action::ALL[i].console_bit())
            .fold(0, |acc, bit| acc | bit)
    }
}

/// Dead zone of the analogue stick.
const STICK_DEADZONE: f32 = 0.5;
/// Dead zone of the right stick (motion sensors): small deflections matter here too.
const TILT_DEADZONE: f32 = 0.12;

/// Stick deflection as a sensor value in thousandths.
fn tilt_amount(v: f32) -> i16 {
    if v.abs() < TILT_DEADZONE {
        0
    } else {
        (v.clamp(-1.0, 1.0) * 1000.0) as i16
    }
}

pub struct Pads {
    gilrs: Option<Gilrs>,
    /// Controller vibration (motor in the cartridge: Drill Dozer, WarioWare: Twisted!).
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

    /// Processes events (refreshes the button states) and returns the buttons pressed since
    /// the last call, which feed the shortcuts and the assignment in the settings.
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

    /// Turns vibration on or off on all controllers that support it. The effect is built
    /// every time it is turned on, so gamepads connected during play vibrate too. Errors are ignored:
    /// missing vibration should not spoil the game.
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

    /// Names of connected controllers (to show in the settings).
    pub fn names(&self) -> Vec<String> {
        self.gilrs
            .as_ref()
            .map(|g| g.gamepads().map(|(_, p)| p.name().to_owned()).collect())
            .unwrap_or_default()
    }

    /// Pressed shortcuts (bits as in [`PAD_HOTKEYS`]) on any controller.
    pub fn hotkeys(&self, map: &PadMap) -> u16 {
        let Some(g) = &self.gilrs else { return 0 };
        g.gamepads().fold(0, |acc, (_, pad)| {
            acc | map.hotkey_mask(|b| pad.is_pressed(b.to_gilrs()))
        })
    }

    /// Tilt from the right stick (right and down positive): the largest deflection among the gamepads.
    pub fn tilt(&self) -> (i16, i16) {
        let mut out = (0i16, 0i16);
        if let Some(g) = &self.gilrs {
            for (_, pad) in g.gamepads() {
                let x = tilt_amount(pad.value(Axis::RightStickX));
                // In gilrs up is positive, in the sensor down.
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

    /// Combined state of all connected controllers (after `poll`).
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
        // A shortcut with a button is swapped with the console: A gets the former turbo button.
        assert_eq!(
            m.set(Action::TurboHold, PadButton::East),
            Ok(Some(Action::A))
        );
        assert_eq!(m.get(Action::A), Some(PadButton::RightTrigger2));
        assert_eq!(m.get(Action::TurboHold), Some(PadButton::East));
        // Between shortcuts a button may also be taken, leaving the other one empty.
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

        // File from before shortcuts: L moved to L2 (free at that time).
        let mut old = PadMap::default();
        assert!(old.parse_line("pad_l", "L2"));
        assert_eq!(old.get(Action::L), Some(PadButton::LeftTrigger2));
        assert_eq!(old.get(Action::Rewind), None, "the shortcut gives way");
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
        assert!(!m.parse_line("pad_pause", "South"), "console button");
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

    /// Every layout that can be clicked together must come back identical after saving and loading.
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
            assert_eq!(loaded, map, "round {round}:\n{text}");
        }
    }
}
