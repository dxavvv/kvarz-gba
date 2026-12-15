//! Wejście z kontrolerów (gilrs) sprowadzone do maski przycisków GBA. Klawiaturę czyta interfejs.

use gba_core::gba::key;
use gilrs::{Axis, Button, Gilrs};

/// Przyciski kontrolera → GBA. Układ „nintendowski”: East = A, South = B.
const PAD: [(Button, u16); 10] = [
    (Button::East, key::A),
    (Button::South, key::B),
    (Button::Select, key::SELECT),
    (Button::Start, key::START),
    (Button::DPadRight, key::RIGHT),
    (Button::DPadLeft, key::LEFT),
    (Button::DPadUp, key::UP),
    (Button::DPadDown, key::DOWN),
    (Button::RightTrigger, key::R),
    (Button::LeftTrigger, key::L),
];

/// Martwa strefa gałki analogowej.
const STICK_DEADZONE: f32 = 0.5;

pub struct Pads {
    gilrs: Option<Gilrs>,
}

impl Pads {
    pub fn new() -> Self {
        match Gilrs::new() {
            Ok(g) => {
                for (_, pad) in g.gamepads() {
                    eprintln!("gamepad: {}", pad.name());
                }
                Self { gilrs: Some(g) }
            }
            Err(e) => {
                eprintln!("note: gamepad support unavailable ({e})");
                Self { gilrs: None }
            }
        }
    }

    /// Łączny stan wszystkich podłączonych kontrolerów.
    pub fn read(&mut self) -> u16 {
        let mut keys = 0;
        if let Some(g) = &mut self.gilrs {
            while g.next_event().is_some() {} // odświeża stany przycisków
            for (_, pad) in g.gamepads() {
                keys |= PAD
                    .iter()
                    .filter(|(b, _)| pad.is_pressed(*b))
                    .fold(0, |acc, (_, bit)| acc | bit);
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
