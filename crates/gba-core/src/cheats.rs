//! Cheat codes in two formats, told apart by the length of the line.
//!
//! **GameShark / Action Replay**: two words of 8+8 digits, encrypted (the way they are usually published,
//! see [`devices`]) or already decrypted, e.g. `02000100 0000FF00`. In decrypted codes
//! the top digit of the first word selects the type and the rest is the address:
//!
//! | Type | Action                          |
//! |------|---------------------------------|
//! | `0`  | write 8 bits (`000000VV`)       |
//! | `1`  | write 16 bits (`0000VVVV`)      |
//! | `2`  | write 32 bits (`VVVVVVVV`)      |
//!
//! **CodeBreaker**, unencrypted: 8+4 digits, e.g. `82025840 0044` (format described in GBATEK,
//! "GBA Cheat Codes – Codebreaker/Xploder"). The first digit is the type:
//!
//! | Type | Action                                                            |
//! |------|-------------------------------------------------------------------|
//! | `0`, `1` | codes that start the device (game ID, hook); skipped          |
//! | `2`, `6`, `E` | 16 bits: OR, AND, addition                               |
//! | `3`, `8` | write 8 / 16 bits                                             |
//! | `4` | series of writes; second line `IIIICCCC SSSS`: value step, count, address step |
//! | `7`, `A`, `B`, `C`, `F` | condition for the next code: =, ≠, >, <, AND ≠ 0  |
//! | `D` | condition: all the given buttons are pressed (`D0000020`)          |
//!
//! Type `5` (a list of bytes) and encryption (`9`) are not supported and are reported as an error.
//!
//! Codes are "frozen": we run them every frame, so the game cannot change the value for long.
//! Text files: one code per line, comments after `#`, `;` or `//`; any separators (space,
//! hyphen) are accepted.

use crate::bus::Bus;

mod devices;

/// Button register (bit cleared = pressed).
const KEYINPUT: u32 = 0x0400_0130;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Width {
    Byte,
    Half,
    Word,
}

impl Width {
    fn bytes(self) -> u32 {
        match self {
            Width::Byte => 1,
            Width::Half => 2,
            Width::Word => 4,
        }
    }

    fn mask(self) -> u32 {
        u32::MAX >> (32 - 8 * self.bytes())
    }

    fn read<B: Bus>(self, bus: &mut B, addr: u32) -> u32 {
        match self {
            Width::Byte => bus.read8(addr).into(),
            Width::Half => bus.read16(addr & !1).into(),
            Width::Word => bus.read32(addr & !3),
        }
    }
}

/// What to do with a memory cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Write,
    Or,
    And,
    Add,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Test {
    Equal,
    NotEqual,
    /// Signed comparisons.
    Greater,
    Less,
    /// Unsigned comparisons.
    Above,
    Below,
    /// `memory AND value` is non-zero / zero.
    AnySet,
    NoneSet,
}

/// Condition on a memory cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Condition {
    pub addr: u32,
    pub value: u32,
    pub width: Width,
    pub test: Test,
    /// `ELSE` branch: the condition is inverted.
    pub negate: bool,
}

impl Condition {
    fn half(addr: u32, value: u32, test: Test) -> Condition {
        Condition {
            addr,
            value: value & 0xFFFF,
            width: Width::Half,
            test,
            negate: false,
        }
    }

    fn holds<B: Bus>(&self, bus: &mut B) -> bool {
        let now = self.width.read(bus, self.addr);
        let shift = 32 - 8 * self.width.bytes();
        let signed = |v: u32| (v << shift) as i32 >> shift;
        let result = match self.test {
            Test::Equal => now == self.value,
            Test::NotEqual => now != self.value,
            Test::Greater => signed(now) > signed(self.value),
            Test::Less => signed(now) < signed(self.value),
            Test::Above => now > self.value,
            Test::Below => now < self.value,
            Test::AnySet => now & self.value != 0,
            Test::NoneSet => now & self.value == 0,
        };
        result != self.negate
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cheat {
    pub addr: u32,
    pub value: u32,
    pub width: Width,
    pub op: Op,
    /// Write through a pointer: `addr` holds the address to which we add this offset.
    pub indirect: Option<u32>,
    /// How many cells the code covers (usually 1, more in series) and how they grow.
    pub count: u32,
    pub addr_step: u32,
    pub value_step: u32,
    /// The code works only when all of them hold.
    pub conditions: Vec<Condition>,
}

/// Address from a code: only RAM, I/O, palette, VRAM and OAM are allowed; writing to ROM or BIOS
/// would achieve nothing.
fn checked_address(first: u32) -> Result<u32, String> {
    let addr = first & 0x0FFF_FFFF;
    if matches!(addr >> 24, 2..=7) {
        Ok(addr)
    } else {
        Err(format!("address {addr:#010x} is outside writable memory"))
    }
}

impl Cheat {
    /// A single write without conditions.
    pub fn new(addr: u32, value: u32, width: Width) -> Cheat {
        Cheat {
            addr,
            value,
            width,
            op: Op::Write,
            indirect: None,
            count: 1,
            addr_step: 0,
            value_step: 0,
            conditions: Vec::new(),
        }
    }

    /// Decodes a pair of GameShark / Action Replay words (address with type, value).
    pub fn decode(first: u32, second: u32) -> Result<Cheat, String> {
        let addr = checked_address(first)?;
        match first >> 28 {
            0 => Ok(Cheat::new(addr, second & 0xFF, Width::Byte)),
            1 => Ok(Cheat::new(addr, second & 0xFFFF, Width::Half)),
            2 => Ok(Cheat::new(addr, second, Width::Word)),
            t => Err(format!("unsupported code type: {t:X}")),
        }
    }

    /// ROM patch (e.g. "walk through walls"): it does not write to memory every frame, but
    /// replaces a halfword in the cartridge while the codes are active (done by `Gba::set_cheats`).
    pub fn is_rom_patch(&self) -> bool {
        self.addr >> 24 >= 8
    }

    /// Runs the code (if its conditions hold).
    pub fn apply<B: Bus>(&self, bus: &mut B) {
        if self.is_rom_patch() || !self.conditions.iter().all(|c| c.holds(bus)) {
            return;
        }
        let (mut addr, mut value) = (self.addr, self.value);
        if let Some(offset) = self.indirect {
            addr = bus.read32(addr & !3).wrapping_add(offset);
            // The pointer is sometimes null (e.g. on the title screen); we then write nowhere.
            if !matches!(addr >> 24, 2..=7) {
                return;
            }
        }
        for _ in 0..self.count {
            match self.width {
                Width::Byte => {
                    let v = self.combine(value, || bus.read8(addr).into());
                    bus.write8(addr, v as u8);
                }
                Width::Half => {
                    let v = self.combine(value, || bus.read16(addr & !1).into());
                    bus.write16(addr & !1, v as u16);
                }
                Width::Word => {
                    let v = self.combine(value, || bus.read32(addr & !3));
                    bus.write32(addr & !3, v);
                }
            }
            addr = addr.wrapping_add(self.addr_step);
            value = value.wrapping_add(self.value_step);
        }
    }

    /// The end of a series must lie in permitted memory too, otherwise a typo in the step or the count
    /// could, for example, overwrite the game's save.
    fn check_range(&self) -> Result<(), String> {
        let steps = u64::from(self.count.saturating_sub(1));
        let end = u64::from(self.addr) + steps * u64::from(self.addr_step);
        if end >= 0x0800_0000 || self.count > 0x4_0000 {
            return Err("the code series runs outside writable memory".into());
        }
        Ok(())
    }

    /// New contents of the cell; the old value is read only when it is needed.
    fn combine(&self, value: u32, old: impl FnOnce() -> u32) -> u32 {
        match self.op {
            Op::Write => value,
            Op::Or => old() | value,
            Op::And => old() & value,
            Op::Add => old().wrapping_add(value),
        }
    }
}

/// Parser state: some codes take several lines, and conditions cover the codes that follow.
#[derive(Default)]
struct Parser {
    cheats: Vec<Cheat>,
    /// Conditions that apply to the codes that follow.
    guards: Vec<Guard>,
    /// A code waiting for its second line, and the number of the first.
    pending: Option<(Pending, usize)>,
}

struct Guard {
    condition: Condition,
    /// How many more codes it covers; `None`: until `ENDIF` or the end of the list.
    left: Option<u32>,
    used: bool,
    line: usize,
}

enum Pending {
    /// CodeBreaker series (type 4).
    Series(Cheat),
    /// Seria Action Replay.
    Slide { addr: u32, width: Width },
    /// Action Replay ROM patch: the value is in the second line.
    RomPatch { addr: u32 },
    /// The second line of a code that we do not run.
    Skip,
}

impl Parser {
    fn push(&mut self, mut cheat: Cheat) {
        cheat.conditions = self.guards.iter().map(|g| g.condition).collect();
        for g in &mut self.guards {
            g.used = true;
            g.left = g.left.map(|n| n.saturating_sub(1));
        }
        self.guards.retain(|g| g.left != Some(0));
        self.cheats.push(cheat);
    }

    /// ROM patch at address `0x08000000 + index * 2`. It is always active, so no condition can
    /// cover it.
    fn rom_patch(&mut self, index: u32, value: u32) -> Result<(), String> {
        if !self.guards.is_empty() {
            return Err("conditional ROM patches aren't supported".into());
        }
        let addr = 0x0800_0000 + (index & 0x00FF_FFFF) * 2;
        self.push(Cheat::new(addr, value & 0xFFFF, Width::Half));
        Ok(())
    }

    /// One line: `digits` is 16 (GameShark) or 12 (CodeBreaker) hexadecimal digits.
    fn line(&mut self, number: usize, digits: &str) -> Result<(), String> {
        let hex = |s: &str| u32::from_str_radix(s, 16).map_err(|e| e.to_string());
        let (first, second) = (hex(&digits[..8])?, hex(&digits[8..])?);
        let code_breaker = digits.len() == 12;

        match self.pending.take() {
            Some((Pending::Series(mut cheat), _)) => {
                if !code_breaker {
                    return Err(
                        "expected the second line of the type 4 code (8+4 hex digits)".into(),
                    );
                }
                cheat.value_step = first >> 16;
                cheat.count = first & 0xFFFF;
                cheat.addr_step = second;
                cheat.check_range()?;
                self.push(cheat);
                return Ok(());
            }
            Some((pending, _)) => {
                if code_breaker {
                    return Err("expected the second line of the code (8+8 hex digits)".into());
                }
                if let Pending::RomPatch { addr } = pending {
                    let (value, _) = Self::second_line(first, second);
                    self.rom_patch(addr, value)?;
                } else if let Pending::Slide { addr, width } = pending {
                    let (value, steps) = Self::second_line(first, second);
                    let mut cheat = Cheat::new(checked_address(addr)?, value & width.mask(), width);
                    cheat.value_step = steps >> 24;
                    cheat.count = steps >> 16 & 0xFF;
                    cheat.addr_step = (steps & 0xFFFF) * width.bytes();
                    cheat.check_range()?;
                    self.push(cheat);
                }
                return Ok(());
            }
            None => {}
        }
        if !code_breaker {
            return self.device_line(number, first, second);
        }

        let value = second as u16;
        let kind = first >> 28;
        match kind {
            0 | 1 => {}
            2 | 3 | 6 | 8 | 0xE => {
                let addr = checked_address(first)?;
                let (value, width) = match kind {
                    3 => (second & 0xFF, Width::Byte),
                    _ => (second, Width::Half),
                };
                let mut cheat = Cheat::new(addr, value, width);
                cheat.op = match kind {
                    2 => Op::Or,
                    6 => Op::And,
                    0xE => Op::Add,
                    _ => Op::Write,
                };
                self.push(cheat);
            }
            4 => {
                let addr = checked_address(first)?;
                let cheat = Cheat::new(addr, second, Width::Half);
                self.pending = Some((Pending::Series(cheat), number));
            }
            7 | 0xA | 0xB | 0xC | 0xF => {
                let test = match kind {
                    7 => Test::Equal,
                    0xA => Test::NotEqual,
                    0xB => Test::Greater,
                    0xC => Test::Less,
                    _ => Test::AnySet,
                };
                let addr = checked_address(first)?;
                self.guard(number, Condition::half(addr, value.into(), test), Some(1));
            }
            0xD if first == 0xD000_0020 => {
                let condition = Condition::half(KEYINPUT, value.into(), Test::NoneSet);
                self.guard(number, condition, Some(1));
            }
            9 => return Err("encrypted CodeBreaker codes (type 9) aren't supported".into()),
            _ => return Err(format!("unsupported code type: {kind:X}")),
        }
        Ok(())
    }

    fn finish(self) -> Result<Vec<Cheat>, String> {
        if let Some((pending, line)) = self.pending {
            return Err(match pending {
                Pending::Series(_) => format!("line {line}: the type 4 code needs a second line"),
                _ => format!("line {line}: the code needs a second line"),
            });
        }
        if let Some(g) = self.guards.iter().find(|g| g.left.is_some() && !g.used) {
            return Err(format!(
                "line {}: a condition needs a code after it",
                g.line
            ));
        }
        Ok(self.cheats)
    }
}

/// Parses text with codes. The error contains the line number.
pub fn parse(text: &str) -> Result<Vec<Cheat>, String> {
    // Notepad may save the file with a BOM at the beginning.
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut parser = Parser::default();
    for (n, line) in text.lines().enumerate() {
        let code = line.split(['#', ';']).next().unwrap_or("");
        let code = code.split("//").next().unwrap_or("");
        let digits: String = code
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '-')
            .collect();
        if digits.is_empty() {
            continue;
        }
        if !matches!(digits.len(), 12 | 16) || !digits.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(format!(
                "line {}: expected 8+8 or 8+4 hex digits, found \"{}\"",
                n + 1,
                code.trim()
            ));
        }
        parser
            .line(n + 1, &digits)
            .map_err(|e| format!("line {}: {e}", n + 1))?;
    }
    parser.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::FlatBus;

    /// Test memory: `FlatBus` masks addresses, so RAM codes land in the low area.
    fn run(text: &str, bus: &mut FlatBus) {
        for cheat in parse(text).unwrap() {
            cheat.apply(bus);
        }
    }

    #[test]
    fn parses_all_widths_with_comments_and_separators() {
        let text =
            "# lives\n02000100 000000FF\n12000102-0000BEEF ; hp\n\n22000104 DEADBEEF // word\n";
        let c = parse(text).unwrap();
        assert_eq!(
            c,
            [
                Cheat::new(0x0200_0100, 0xFF, Width::Byte),
                Cheat::new(0x0200_0102, 0xBEEF, Width::Half),
                Cheat::new(0x0200_0104, 0xDEAD_BEEF, Width::Word),
            ]
        );
    }

    #[test]
    fn byte_order_mark_is_ignored() {
        assert_eq!(parse("\u{feff}02000100 000000FF\r\n").unwrap().len(), 1);
    }

    #[test]
    fn rejects_bad_lines_with_line_number() {
        assert!(
            parse("02000100 000000FF\nXYZ\n")
                .unwrap_err()
                .starts_with("line 2")
        );
        assert!(parse("32000100 00000001").unwrap_err().contains("type"));
        assert!(parse("08000000 00000001").unwrap_err().contains("writable"));
        assert!(parse("88000000 0001").unwrap_err().contains("writable"));
        assert!(parse("52000100 0004").unwrap_err().contains("type: 5"));
        assert!(parse("9ABCDEF0 1234").unwrap_err().contains("encrypted"));
        assert!(parse("D0000021 0001").unwrap_err().contains("type: D"));
        assert!(
            parse("72000100 0001\n")
                .unwrap_err()
                .starts_with("line 1: a condition")
        );
        assert!(
            parse("42000100 0001")
                .unwrap_err()
                .contains("needs a second line")
        );
        assert!(
            parse("47FF0000 0001\n00000003 8000")
                .unwrap_err()
                .contains("runs outside")
        );
        assert!(parse("47FF0000 0001\n00000002 8000").is_ok());
        assert!(
            parse("42000100 0001\n02000100 000000FF")
                .unwrap_err()
                .starts_with("line 2")
        );
    }

    #[test]
    fn apply_writes_value_with_requested_width() {
        let mut bus = FlatBus::new(0x1000);
        bus.write32(0x100, 0x1122_3344);
        Cheat::new(0x0200_0101, 0xAA, Width::Byte).apply(&mut bus);
        assert_eq!(bus.read32(0x100), 0x1122_AA44);
        Cheat::new(0x0200_0100, 0xBEEF, Width::Half).apply(&mut bus);
        assert_eq!(bus.read16(0x100), 0xBEEF);
    }

    #[test]
    fn code_breaker_writes_and_skips_enable_codes() {
        let mut bus = FlatBus::new(0x1000);
        let text = "000014D1 000A\n10044EC8 0007\n32000100 00AB\n82000102 1234\n";
        assert_eq!(parse(text).unwrap().len(), 2, "start-up codes are dropped");
        run(text, &mut bus);
        assert_eq!(bus.read32(0x100), 0x1234_00AB);
    }

    #[test]
    fn code_breaker_modifies_the_current_value() {
        let mut bus = FlatBus::new(0x1000);
        bus.write16(0x100, 0x00F0);
        run("22000100 000F", &mut bus);
        assert_eq!(bus.read16(0x100), 0x00FF);
        run("62000100 0F0F", &mut bus);
        assert_eq!(bus.read16(0x100), 0x000F);
        run("E2000100 0001", &mut bus);
        assert_eq!(bus.read16(0x100), 0x0010);
        run("E2000100 FFFF", &mut bus);
        assert_eq!(bus.read16(0x100), 0x000F, "adding FFFF subtracts 1");
    }

    #[test]
    fn code_breaker_series_steps_value_and_address() {
        let mut bus = FlatBus::new(0x1000);
        // 3 writes from 0x100 every 4 bytes, values 10, 12, 14.
        run("42000100 0010\n00020003 0004", &mut bus);
        assert_eq!(bus.read16(0x100), 0x10);
        assert_eq!(bus.read16(0x104), 0x12);
        assert_eq!(bus.read16(0x108), 0x14);
        assert_eq!(bus.read16(0x10C), 0);
        assert_eq!(bus.read16(0x102), 0);
    }

    #[test]
    fn code_breaker_conditions_guard_only_the_next_code() {
        // (type, value in memory, argument, whether it holds)
        for (kind, memory, argument, expected) in [
            (0x7, 5, 5, true),
            (0x7, 5, 6, false),
            (0xA, 5, 6, true),
            (0xA, 5, 5, false),
            (0xB, 5, 4, true),
            (0xB, 0xFFFF, 0, false),
            (0xC, 0xFFFF, 0, true),
            (0xC, 5, 4, false),
            (0xF, 0b0110, 0b0100, true),
            (0xF, 0b0110, 0b1001, false),
        ] {
            let mut bus = FlatBus::new(0x1000);
            bus.write16(0x100, memory);
            run(
                &format!("{kind:X}2000100 {argument:04X}\n82000200 0001\n82000202 0001"),
                &mut bus,
            );
            assert_eq!(bus.read16(0x200), u16::from(expected), "type {kind:X}");
            assert_eq!(bus.read16(0x202), 1, "the next code always works");
        }
    }

    #[test]
    fn code_breaker_conditions_stack_and_cover_a_whole_series() {
        let text = "72000100 0001\n72000102 0002\n42000200 0007\n00000002 0002";
        let mut bus = FlatBus::new(0x1000);
        bus.write16(0x100, 1);
        run(text, &mut bus);
        assert_eq!(bus.read32(0x200), 0, "the second condition does not hold");
        bus.write16(0x102, 2);
        run(text, &mut bus);
        assert_eq!(bus.read32(0x200), 0x0007_0007);
    }

    #[test]
    fn code_breaker_key_condition_needs_all_listed_buttons() {
        let mut bus = FlatBus::new(0x1000);
        let keys = KEYINPUT & 0xFFF;
        // Buttons L (bit 9) and R (bit 8); bit cleared = pressed.
        let text = "D0000020 0300\n82000200 0001";
        bus.write16(keys, 0x03FF & !0x0100);
        run(text, &mut bus);
        assert_eq!(bus.read16(0x200), 0, "only R");
        bus.write16(keys, 0x03FF & !0x0300);
        run(text, &mut bus);
        assert_eq!(bus.read16(0x200), 1);
    }
}
