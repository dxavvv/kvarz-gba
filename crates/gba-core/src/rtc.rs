//! Real-time clock of the cartridge (Seiko S-3511A), connected through the GPIO port.
//!
//! The port lies in ROM at 0x080000C4 (data), 0x080000C6 (direction) and 0x080000C8
//! (control; bit 0 = reading the port enabled). Pins: bit 0 = SCK, bit 1 = SIO, bit 2 = CS.
//!
//! Protocol (as in the SDK, e.g. `siirtc.c`): with CS=1 the GBA sends the command byte
//! **MSB-first** (`0110 rrr d`: rrr = register, d = 1 read/0 write), after which
//! the data goes **LSB-first**, one bit per rising edge of SCK.

use crate::state::{Snapshot, StateReader, StateWriter};

/// Time as decimal numbers (the chip itself converts to BCD).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RtcTime {
    /// Rok 0–99 (2000–2099).
    pub year: u8,
    pub month: u8,
    pub day: u8,
    /// 0 = niedziela.
    pub weekday: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

impl Default for RtcTime {
    fn default() -> Self {
        // A fixed date makes runs deterministic (tests, save states).
        Self {
            year: 1,
            month: 1,
            day: 1,
            weekday: 1,
            hour: 0,
            minute: 0,
            second: 0,
        }
    }
}

/// Time source supplied by the frontend (the core does not know the system clock).
pub type Clock = Box<dyn FnMut() -> RtcTime + Send>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Idle,
    Command,
    /// The GBA sends data (register write): how many bytes we still expect.
    Write {
        reg: u8,
        remaining: u8,
    },
    /// The chip sends data (register read).
    Read,
}

pub struct Rtc {
    clock: Option<Clock>,
    /// Port values: data, direction (1 = GBA output), control.
    data: u8,
    direction: u8,
    read_enabled: bool,
    cs: bool,
    sck: bool,
    phase: Phase,
    bit_count: u8,
    shift: u8,
    status: u8,
    /// Bytes of the response and the position (bit in byte / byte).
    out: Vec<u8>,
    out_byte: usize,
    out_bit: u8,
    /// The bit the chip drives on SIO.
    sio_out: bool,
}

impl Default for Rtc {
    fn default() -> Self {
        Self::new()
    }
}

fn bcd(v: u8) -> u8 {
    (v / 10) << 4 | (v % 10)
}

impl Rtc {
    pub fn new() -> Self {
        Self {
            clock: None,
            data: 0,
            direction: 0,
            read_enabled: false,
            cs: false,
            sck: false,
            phase: Phase::Idle,
            bit_count: 0,
            shift: 0,
            status: 0,
            out: Vec::new(),
            out_byte: 0,
            out_bit: 0,
            sio_out: false,
        }
    }

    pub fn set_clock(&mut self, clock: Clock) {
        self.clock = Some(clock);
    }

    fn now(&mut self) -> RtcTime {
        match &mut self.clock {
            Some(c) => c(),
            None => RtcTime::default(),
        }
    }

    /// Whether reads from 0x080000C4..=C9 should return the port instead of ROM bytes.
    pub fn readable(&self) -> bool {
        self.read_enabled
    }

    /// Reads a port register (`offset` = 0xC4, 0xC6 or 0xC8, even).
    pub fn read(&self, offset: u32) -> u16 {
        match offset & !1 {
            0xC4 => {
                // Input pins show the state driven by the chip (SIO only), output pins show the latch.
                let mut v = self.data & self.direction;
                if self.direction & 2 == 0 && self.sio_out {
                    v |= 2;
                }
                v as u16
            }
            0xC6 => self.direction as u16,
            _ => self.read_enabled as u16,
        }
    }

    pub fn write(&mut self, offset: u32, value: u16) {
        match offset & !1 {
            0xC4 => {
                self.data = value as u8 & 0xF;
                self.update();
            }
            0xC6 => self.direction = value as u8 & 0xF,
            _ => self.read_enabled = value & 1 != 0,
        }
    }

    /// Processes a change of the pin state (called after every write to the data port).
    fn update(&mut self) {
        let sck = self.data & 1 != 0;
        let sio = self.data & 2 != 0;
        let cs = self.data & 4 != 0;

        if cs && !self.cs {
            // CS 0→1 begins a transaction.
            self.phase = Phase::Command;
            self.bit_count = 0;
            self.shift = 0;
        } else if !cs {
            self.phase = Phase::Idle;
        }

        if cs && sck && !self.sck {
            self.rising_edge(sio);
        }
        self.cs = cs;
        self.sck = sck;
    }

    fn rising_edge(&mut self, sio: bool) {
        match self.phase {
            Phase::Idle => {}
            Phase::Command => {
                self.shift = self.shift << 1 | sio as u8; // komenda: MSB-first
                self.bit_count += 1;
                if self.bit_count == 8 {
                    self.bit_count = 0;
                    self.start_command(self.shift);
                    self.shift = 0;
                }
            }
            Phase::Write { reg, remaining } => {
                self.shift |= (sio as u8) << self.bit_count; // data: LSB-first
                self.bit_count += 1;
                if self.bit_count == 8 {
                    let byte = self.shift;
                    self.shift = 0;
                    self.bit_count = 0;
                    if reg == 1 {
                        self.status = byte; // the other write registers are ignored
                    }
                    self.phase = if remaining > 1 {
                        Phase::Write {
                            reg,
                            remaining: remaining - 1,
                        }
                    } else {
                        Phase::Idle
                    };
                }
            }
            Phase::Read => {
                // The chip drives the next bit just before the GBA reads it (after the rising SCK).
                let byte = self.out.get(self.out_byte).copied().unwrap_or(0);
                self.sio_out = byte >> self.out_bit & 1 != 0;
                self.out_bit += 1;
                if self.out_bit == 8 {
                    self.out_bit = 0;
                    self.out_byte += 1;
                }
            }
        }
    }

    fn start_command(&mut self, cmd: u8) {
        if cmd >> 4 != 0b0110 {
            self.phase = Phase::Idle;
            return;
        }
        let reg = (cmd >> 1) & 7;
        let read = cmd & 1 != 0;
        let len = match reg {
            1 => 1,
            2 => 7,
            3 => 3,
            4 => 3,
            _ => 0,
        };
        if reg == 0 {
            self.status = 0; // Reset command
        }
        if read {
            self.out = self.read_register(reg);
            self.out_byte = 0;
            self.out_bit = 0;
            self.phase = if len > 0 { Phase::Read } else { Phase::Idle };
        } else {
            self.phase = if len > 0 {
                Phase::Write {
                    reg,
                    remaining: len,
                }
            } else {
                Phase::Idle
            };
        }
    }

    fn read_register(&mut self, reg: u8) -> Vec<u8> {
        let t = self.now();
        let hour = if self.status & 0x40 != 0 {
            bcd(t.hour) // 24-hour mode
        } else {
            let pm = if t.hour >= 12 { 0x80 } else { 0 };
            bcd(if t.hour.is_multiple_of(12) {
                12
            } else {
                t.hour % 12
            }) | pm
        };
        match reg {
            1 => vec![self.status],
            2 => vec![
                bcd(t.year),
                bcd(t.month),
                bcd(t.day),
                bcd(t.weekday),
                hour,
                bcd(t.minute),
                bcd(t.second),
            ],
            3 => vec![hour, bcd(t.minute), bcd(t.second)],
            _ => vec![0; 3],
        }
    }
}

impl Snapshot for Rtc {
    fn save(&self, w: &mut StateWriter) {
        w.u8(self.data);
        w.u8(self.direction);
        w.bool(self.read_enabled);
        w.bool(self.cs);
        w.bool(self.sck);
        let (tag, reg, remaining) = match self.phase {
            Phase::Idle => (0, 0, 0),
            Phase::Command => (1, 0, 0),
            Phase::Write { reg, remaining } => (2, reg, remaining),
            Phase::Read => (3, 0, 0),
        };
        w.u8(tag);
        w.u8(reg);
        w.u8(remaining);
        w.u8(self.bit_count);
        w.u8(self.shift);
        w.u8(self.status);
        w.vec(&self.out);
        w.u32(self.out_byte as u32);
        w.u8(self.out_bit);
        w.bool(self.sio_out);
    }

    fn load(&mut self, r: &mut StateReader) {
        self.data = r.u8();
        self.direction = r.u8();
        self.read_enabled = r.bool();
        self.cs = r.bool();
        self.sck = r.bool();
        let (tag, reg, remaining) = (r.u8(), r.u8(), r.u8());
        self.phase = match tag {
            1 => Phase::Command,
            2 => Phase::Write { reg, remaining },
            3 => Phase::Read,
            _ => Phase::Idle,
        };
        self.bit_count = r.u8();
        self.shift = r.u8();
        self.status = r.u8();
        self.out = r.vec();
        self.out_byte = r.u32() as usize;
        self.out_bit = r.u8();
        self.sio_out = r.bool();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Simulates bit-banging from the SDK: sets the pins and writes the port.
    struct Gba<'a>(&'a mut Rtc);

    impl Gba<'_> {
        fn pins(&mut self, sck: bool, sio: bool, cs: bool) {
            self.0
                .write(0xC4, sck as u16 | (sio as u16) << 1 | (cs as u16) << 2);
        }

        fn start(&mut self) {
            self.0.write(0xC8, 1);
            self.0.write(0xC6, 7); // SCK, SIO, CS as outputs
            self.pins(true, false, false);
            self.pins(true, false, true);
        }

        fn send_command(&mut self, cmd: u8) {
            for i in (0..8).rev() {
                let bit = cmd >> i & 1 != 0;
                self.pins(false, bit, true);
                self.pins(true, bit, true);
            }
        }

        fn send_data(&mut self, byte: u8) {
            for i in 0..8 {
                let bit = byte >> i & 1 != 0;
                self.pins(false, bit, true);
                self.pins(true, bit, true);
            }
        }

        fn read_byte(&mut self) -> u8 {
            self.0.write(0xC6, 5); // SIO as input
            let mut v = 0;
            for i in 0..8 {
                self.pins(false, false, true);
                self.pins(true, false, true);
                v |= ((self.0.read(0xC4) >> 1) as u8 & 1) << i;
            }
            self.0.write(0xC6, 7);
            v
        }

        fn end(&mut self) {
            self.pins(true, false, false);
        }
    }

    fn rtc_with_time(t: RtcTime) -> Rtc {
        let mut r = Rtc::new();
        r.set_clock(Box::new(move || t));
        r
    }

    #[test]
    fn reads_datetime_as_bcd() {
        let mut rtc = rtc_with_time(RtcTime {
            year: 24,
            month: 12,
            day: 8,
            weekday: 2,
            hour: 17,
            minute: 5,
            second: 59,
        });
        let mut g = Gba(&mut rtc);
        g.start();
        g.send_command(0x62); // status: write
        g.send_data(0x40); // 24h mode
        g.end();
        g.start();
        g.send_command(0x65); // datetime: read
        let bytes: Vec<u8> = (0..7).map(|_| g.read_byte()).collect();
        g.end();
        assert_eq!(bytes, vec![0x24, 0x12, 0x08, 0x02, 0x17, 0x05, 0x59]);
    }

    #[test]
    fn twelve_hour_mode_sets_pm_flag() {
        let mut rtc = rtc_with_time(RtcTime {
            hour: 15,
            ..RtcTime::default()
        });
        let mut g = Gba(&mut rtc);
        g.start();
        g.send_command(0x67); // time: read (status = 0 → 12h mode)
        let hour = g.read_byte();
        assert_eq!(hour, 0x80 | 0x03);
    }

    #[test]
    fn status_register_roundtrip() {
        let mut rtc = Rtc::new();
        let mut g = Gba(&mut rtc);
        g.start();
        g.send_command(0x62);
        g.send_data(0x48);
        g.end();
        g.start();
        g.send_command(0x63);
        assert_eq!(g.read_byte(), 0x48);
    }

    #[test]
    fn port_is_unreadable_until_enabled() {
        let rtc = Rtc::new();
        assert!(!rtc.readable());
    }

    #[test]
    fn invalid_command_is_ignored() {
        let mut rtc = Rtc::new();
        let mut g = Gba(&mut rtc);
        g.start();
        g.send_command(0x15);
        assert_eq!(g.0.phase, Phase::Idle);
    }
}
