//! Sprzęt w kartridżu poza pamięcią zapisu: silnik wibracji, żyroskop i czujnik słońca na porcie
//! GPIO (0x080000C4–C9) oraz przechyłomierz w obszarze SRAM. Opis: GBATEK, rozdziały
//! „GBA Cart I/O Port (GPIO)”, „Gyro Sensor”, „Solar Sensor” i „Tilt Sensor”.
//!

use crate::state::{Snapshot, StateReader, StateWriter};

/// Najwyższy poziom światła w [`SensorInput::light`].
pub const MAX_LIGHT: u8 = 10;

/// Co gracz „robi” z kartridżem; podawane przez frontend.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SensorInput {
    /// Obrót wokół osi patrzenia, -1000..=1000; dodatni = zgodnie z ruchem wskazówek zegara.
    pub rotation: i16,
    /// Przechył w poziomie i w pionie, -1000..=1000; dodatni = w prawo / w dół.
    pub tilt_x: i16,
    pub tilt_y: i16,
    /// Jasność: 0 (ciemno) ..= [`MAX_LIGHT`] (pełne słońce).
    pub light: u8,
}

/// Który sprzęt ma kartridż.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Hardware {
    pub rumble: bool,
    pub gyro: bool,
    pub solar: bool,
    pub tilt: bool,
}

impl Hardware {
    /// Rozpoznaje grę po kodzie z nagłówka (bajty 0xAC..0xAE, bez litery regionu).
    pub fn detect(rom: &[u8]) -> Hardware {
        let code = rom.get(0xAC..0xAF).unwrap_or_default();
        Hardware {
            // Drill Dozer, WarioWare: Twisted!
            rumble: matches!(code, b"V49" | b"RZW"),
            // WarioWare: Twisted!
            gyro: code == b"RZW",
            // Boktai 1–3
            solar: matches!(code, b"U3I" | b"U32" | b"U33"),
            // Yoshi Topsy-Turvy, Koro Koro Puzzle
            tilt: matches!(code, b"KYG" | b"KHP"),
        }
    }

    pub fn uses_gpio(self) -> bool {
        self.rumble || self.gyro || self.solar
    }
}

/// Położenie spoczynkowe i pełne wychylenie żyroskopu (wartości z 12-bitowego przetwornika).
const GYRO_CENTER: i32 = 0x6C0;
const GYRO_RANGE: i32 = 0x200;
/// Czujnik słońca zwraca tym mniej, im jaśniej.
const SOLAR_DARK: u16 = 0xE8;
const SOLAR_BRIGHT: u16 = 0x50;
const TILT_CENTER: i32 = 0x3A0;
const TILT_RANGE: i32 = 0xE0;

fn scaled(center: i32, range: i32, amount: i16) -> u16 {
    (center + i32::from(amount.clamp(-1000, 1000)) * range / 1000) as u16
}

/// Port GPIO: cztery linie, których kierunek ustawia gra.
pub(crate) struct Port {
    hardware: Hardware,
    data: u8,
    /// Bit ustawiony = linia jest wyjściem konsoli.
    direction: u8,
    readable: bool,
    gyro_shift: u16,
    gyro_clock: bool,
    solar_count: u16,
    solar_target: u16,
    solar_clock: bool,
}

impl Port {
    /// Bit 3: silnik wibracji (wyjście) albo sygnał czujnika słońca (wejście).
    const MOTOR: u8 = 8;

    pub(crate) fn new(hardware: Hardware) -> Self {
        Self {
            hardware,
            data: 0,
            direction: 0,
            readable: false,
            gyro_shift: 0,
            gyro_clock: false,
            solar_count: 0,
            solar_target: SOLAR_DARK,
            solar_clock: false,
        }
    }

    /// Zapis rejestru portu (`offset` = 0xC4, 0xC6 albo 0xC8).
    pub(crate) fn write(&mut self, offset: u32, value: u16, input: &SensorInput) {
        match offset {
            0xC4 => {
                self.data = (value & 0xF) as u8;
                self.drive(input);
            }
            0xC6 => self.direction = (value & 0xF) as u8,
            0xC8 => self.readable = value & 1 != 0,
            _ => {}
        }
    }

    /// Układy w kartridżu widzą linie, które konsola wystawia.
    fn drive(&mut self, input: &SensorInput) {
        let pins = self.data & self.direction;
        if self.hardware.gyro {
            // Bit 0: start przetwarzania; bit 1: zegar, na opadającym zboczu kolejny bit.
            if pins & 1 != 0 {
                self.gyro_shift = scaled(GYRO_CENTER, GYRO_RANGE, input.rotation);
            }
            let clock = pins & 2 != 0;
            if self.gyro_clock && !clock {
                self.gyro_shift <<= 1;
            }
            self.gyro_clock = clock;
        }
        // Bit 2 to CS zegara (Boktai ma oba układy na jednym porcie): czujnik milczy, gdy wysoki.
        if self.hardware.solar && pins & 4 == 0 {
            // Bit 1: zerowanie licznika; bit 0: zegar licznika.
            if pins & 2 != 0 {
                self.solar_count = 0;
                let level = u16::from(input.light.min(MAX_LIGHT));
                self.solar_target =
                    SOLAR_DARK - level * (SOLAR_DARK - SOLAR_BRIGHT) / u16::from(MAX_LIGHT);
            }
            let clock = pins & 1 != 0;
            if clock && !self.solar_clock {
                self.solar_count = (self.solar_count + 1).min(0x100);
            }
            self.solar_clock = clock;
        }
    }

    /// Stan linii będących wejściami konsoli (bity 0–3).
    pub(crate) fn inputs(&self) -> u8 {
        let mut pins = 0;
        if self.hardware.gyro {
            pins |= ((self.gyro_shift >> 15) as u8) << 2;
        }
        if self.hardware.solar {
            pins |= u8::from(self.solar_count >= self.solar_target) << 3;
        }
        pins & !self.direction
    }

    /// Odczyt rejestru; `None`, gdy port jest tylko do zapisu (widać wtedy zwykły ROM).
    pub(crate) fn read(&self, offset: u32) -> Option<u16> {
        if !self.readable {
            return None;
        }
        match offset {
            0xC4 => Some(u16::from(self.data & self.direction | self.inputs())),
            0xC6 => Some(u16::from(self.direction)),
            0xC8 => Some(1),
            _ => None,
        }
    }

    pub(crate) fn motor(&self) -> bool {
        self.hardware.rumble && self.data & self.direction & Self::MOTOR != 0
    }
}

/// Do save state'u trafia głównie to, co gra ustawia raz na początku (kierunek linii, włączony
/// odczyt) – bez tego po wczytaniu stanu w świeżo uruchomionej grze czujnik by milczał.
impl Snapshot for Port {
    fn save(&self, w: &mut StateWriter) {
        w.u8(self.data);
        w.u8(self.direction);
        w.bool(self.readable);
        w.u16(self.gyro_shift);
        w.bool(self.gyro_clock);
        w.u16(self.solar_count);
        w.u16(self.solar_target);
        w.bool(self.solar_clock);
    }

    fn load(&mut self, r: &mut StateReader) {
        self.data = r.u8() & 0xF;
        self.direction = r.u8() & 0xF;
        self.readable = r.bool();
        self.gyro_shift = r.u16();
        self.gyro_clock = r.bool();
        self.solar_count = r.u16();
        self.solar_target = r.u16();
        self.solar_clock = r.bool();
    }
}

/// Przechyłomierz: rejestry o szerokości bajtu pod 0x0E008000–0x0E008500.
pub(crate) struct Tilt {
    armed: bool,
    x: u16,
    y: u16,
}

impl Tilt {
    pub(crate) fn new() -> Self {
        Self {
            armed: false,
            x: TILT_CENTER as u16,
            y: TILT_CENTER as u16,
        }
    }

    pub(crate) fn write(&mut self, offset: u32, value: u8, input: &SensorInput) {
        match (offset, value) {
            (0x8000, 0x55) => self.armed = true,
            (0x8100, 0xAA) if self.armed => {
                self.armed = false;
                self.x = scaled(TILT_CENTER, TILT_RANGE, input.tilt_x);
                self.y = scaled(TILT_CENTER, TILT_RANGE, input.tilt_y);
            }
            _ => {}
        }
    }

    /// `None` = adres nie należy do czujnika.
    pub(crate) fn read(&self, offset: u32) -> Option<u8> {
        match offset {
            0x8200 => Some(self.x as u8),
            // Bit 7: pomiar gotowy (u nas zawsze natychmiast).
            0x8300 => Some((self.x >> 8) as u8 & 0xF | 0x80),
            0x8400 => Some(self.y as u8),
            0x8500 => Some((self.y >> 8) as u8 & 0xF),
            _ => None,
        }
    }
}

impl Snapshot for Tilt {
    fn save(&self, w: &mut StateWriter) {
        w.bool(self.armed);
        w.u16(self.x);
        w.u16(self.y);
    }

    fn load(&mut self, r: &mut StateReader) {
        self.armed = r.bool();
        self.x = r.u16();
        self.y = r.u16();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hardware(code: &[u8; 4]) -> Hardware {
        let mut rom = vec![0; 0x200];
        rom[0xAC..0xB0].copy_from_slice(code);
        Hardware::detect(&rom)
    }

    #[test]
    fn games_are_recognised_by_their_code() {
        let wario = hardware(b"RZWE");
        assert!(wario.rumble && wario.gyro && !wario.solar && !wario.tilt);
        assert!(hardware(b"V49E").rumble && !hardware(b"V49E").gyro);
        for code in [b"U3IP", b"U32E", b"U33J"] {
            assert!(hardware(code).solar);
        }
        assert!(hardware(b"KYGE").tilt && !hardware(b"KYGE").uses_gpio());
        assert!(hardware(b"KHPJ").tilt);
        assert_eq!(hardware(b"BPRE"), Hardware::default());
        assert_eq!(Hardware::detect(&[]), Hardware::default());
    }

    /// Procedura `read_gyro` z GBATEK, krok po kroku.
    fn read_gyro(port: &mut Port, input: &SensorInput) -> u16 {
        port.write(0xC8, 1, input);
        port.write(0xC6, 0x0B, input);
        let mut r2 = port.read(0xC4).unwrap() | 3;
        port.write(0xC4, r2, input);
        r2 &= !1;
        port.write(0xC4, r2, input);
        r2 &= !2;
        let mut value = 0u32;
        for _ in 0..16 {
            let data = port.read(0xC4).unwrap();
            port.write(0xC4, r2, input);
            value = value << 1 | u32::from(data >> 2 & 1);
            port.write(0xC4, r2 | 2, input);
        }
        (value & 0x0FFF) as u16
    }

    #[test]
    fn gyro_reports_rest_and_rotation_in_both_directions() {
        let mut port = Port::new(hardware(b"RZWE"));
        let mut input = SensorInput::default();
        assert_eq!(read_gyro(&mut port, &input), 0x6C0);
        input.rotation = 1000;
        assert_eq!(read_gyro(&mut port, &input), 0x8C0);
        input.rotation = -500;
        assert_eq!(read_gyro(&mut port, &input), 0x5C0);
        input.rotation = i16::MIN;
        assert_eq!(read_gyro(&mut port, &input), 0x4C0, "wartość przycięta");
    }

    #[test]
    fn rumble_still_works_next_to_the_gyro() {
        let mut port = Port::new(hardware(b"RZWE"));
        let input = SensorInput::default();
        port.write(0xC6, 0x0B, &input);
        port.write(0xC4, 8, &input);
        assert!(port.motor());
        port.write(0xC4, 0, &input);
        assert!(!port.motor());
    }

    /// Przykładowa procedura z GBATEK: liczy kroki licznika do momentu zapalenia flagi.
    fn read_solar(port: &mut Port, input: &SensorInput) -> u16 {
        port.write(0xC8, 1, input);
        port.write(0xC6, 7, input);
        port.write(0xC4, 2, input);
        port.write(0xC4, 0, input);
        let mut level = 0;
        loop {
            port.write(0xC4, 1, input);
            port.write(0xC4, 0, input);
            if port.read(0xC4).unwrap() & 8 != 0 {
                return level;
            }
            level += 1;
            if level == 0x100 {
                return level;
            }
        }
    }

    #[test]
    fn solar_sensor_counts_less_the_brighter_it_is() {
        let mut port = Port::new(hardware(b"U3IE"));
        let mut input = SensorInput::default();
        assert_eq!(read_solar(&mut port, &input), 0xE7);
        input.light = MAX_LIGHT;
        assert_eq!(read_solar(&mut port, &input), 0x4F);
        input.light = 5;
        assert_eq!(read_solar(&mut port, &input), 0x9B);
        input.light = 255;
        assert_eq!(read_solar(&mut port, &input), 0x4F, "poziom przycięty");
    }

    #[test]
    fn solar_sensor_ignores_clock_traffic() {
        let mut port = Port::new(hardware(b"U3IE"));
        let input = SensorInput::default();
        assert_eq!(read_solar(&mut port, &input), 0xE7);
        // Transmisja RTC (CS wysoki) nie może ruszać licznika ani go zerować.
        port.write(0xC6, 7, &input);
        for pins in [5, 4, 7, 6, 5] {
            port.write(0xC4, pins, &input);
        }
        port.write(0xC4, 0, &input);
        assert_eq!(port.read(0xC4).unwrap() & 8, 8);
    }

    #[test]
    fn tilt_sensor_samples_on_the_two_writes() {
        let mut tilt = Tilt::new();
        let input = SensorInput {
            tilt_x: 1000,
            tilt_y: -1000,
            ..SensorInput::default()
        };
        let read = |t: &Tilt| {
            let x =
                u16::from(t.read(0x8200).unwrap()) | u16::from(t.read(0x8300).unwrap() & 0xF) << 8;
            let y = u16::from(t.read(0x8400).unwrap()) | u16::from(t.read(0x8500).unwrap()) << 8;
            (x, y)
        };
        assert_eq!(read(&tilt), (0x3A0, 0x3A0));
        assert_eq!(tilt.read(0x8300).unwrap() & 0x80, 0x80, "gotowy");
        tilt.write(0x8100, 0xAA, &input);
        assert_eq!(read(&tilt), (0x3A0, 0x3A0), "bez 0x55 nic się nie dzieje");
        tilt.write(0x8000, 0x55, &input);
        tilt.write(0x8100, 0xAA, &input);
        assert_eq!(read(&tilt), (0x480, 0x2C0));
        assert_eq!(tilt.read(0x8000), None);
    }
}
