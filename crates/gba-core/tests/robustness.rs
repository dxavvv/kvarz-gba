//! Broken or hostile input (a ROM, a save file, a save state from somebody on the internet) may
//! give nonsense on the screen, but must not crash the emulator.

use gba_core::Gba;

/// Repeatable pseudo-random number generator (xorshift).
struct Random(u32);

impl Random {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        self.next() as usize % n
    }

    fn bytes(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| self.next() as u8).collect()
    }
}

/// A ROM with a `b .` loop, a save memory marker and a game code (for the clock and the sensors).
fn rom(code: &[u8; 4], marker: &[u8]) -> Vec<u8> {
    let mut rom = vec![0u8; 0x1000];
    rom[..4].copy_from_slice(&0xEAFF_FFFEu32.to_le_bytes());
    rom[0xAC..0xB0].copy_from_slice(code);
    rom[0x200..0x200 + marker.len()].copy_from_slice(marker);
    rom
}

const CARTS: [(&[u8; 4], &[u8]); 6] = [
    (b"AAAA", b"SRAM_V113"),
    (b"AAAA", b"FLASH1M_V103"),
    (b"AAAA", b"EEPROM_V122"),
    (b"RZWE", b"SRAM_V113"),
    (b"U3IE", b"EEPROM_V122 SIIRTC_V001"),
    (b"KYGE", b"EEPROM_V122"),
];

#[test]
fn random_code_runs_without_panicking() {
    let mut random = Random(0x1234_5678);
    for round in 0..40 {
        let mut bytes = random.bytes(0x8000);
        // Starts in ARM mode or jumps to Thumb at once, to exercise both decoders.
        if round % 2 == 1 {
            bytes[..4].copy_from_slice(&0xE28F_0001u32.to_le_bytes()); // add r0, pc, #1
            bytes[4..8].copy_from_slice(&0xE12F_FF10u32.to_le_bytes()); // bx r0
        }
        let mut gba = Gba::new(bytes, None, true);
        for _ in 0..3 {
            gba.run_frame();
        }
    }
}

/// Code that keeps writing random values to random I/O registers.
#[test]
fn random_io_writes_run_without_panicking() {
    let mut random = Random(0x0BAD_CAFE);
    for _ in 0..60 {
        let mut words = Vec::new();
        for _ in 0..300 {
            let register = random.below(0x210) as u32 & !1;
            let value = random.next();
            words.extend([
                0xE59F_0008, // ldr r0, [pc, #8]   (address)
                0xE59F_1008, // ldr r1, [pc, #8]   (value)
                if random.below(2) == 0 {
                    0xE1C0_10B0 // strh r1, [r0]
                } else {
                    0xE580_1000 // str r1, [r0]
                },
                0xEA00_0001, // b past the constants
                0x0400_0000 | register,
                value,
            ]);
        }
        words.push(0xEAFF_FFFE);
        let bytes = words.iter().flat_map(|w: &u32| w.to_le_bytes()).collect();
        let mut gba = Gba::new(bytes, None, true);
        for _ in 0..3 {
            gba.run_frame();
        }
    }
}

/// H-blank transfers longer than the line itself: they once overflowed the stack. The emulator must go on
/// delivering frames, and with a single such channel the game has time between the transfers.
#[test]
fn endless_hblank_dma_still_lets_the_game_run() {
    // (DMA channels): one long one, and two that trigger each other.
    for channels in [&[3u32][..], &[0, 3]] {
        let mut words: Vec<u32> = Vec::new();
        let mut store = |address: u32, value: u32| {
            // ldr r0, [pc, #8]; ldr r1, [pc, #8]; str r1, [r0]; b past the constants
            words.extend([
                0xE59F_0008,
                0xE59F_1008,
                0xE580_1000,
                0xEA00_0001,
                address,
                value,
            ]);
        };
        for &ch in channels {
            let base = 0x0400_00B0 + ch * 12;
            store(base, 0x0200_0000);
            store(base + 4, 0x0201_0000);
            // Enabled, H-blank, repeated, source and destination fixed, maximum number of words.
            store(base + 8, 0xA740_0000);
        }
        // mov r2, #0x03000000; loop: add r3, r3, #1; str r3, [r2]; b loop
        words.extend([0xE3A0_2403, 0xE283_3001, 0xE582_3000, 0xEAFF_FFFC]);
        let bytes = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        let mut gba = Gba::new(bytes, None, true);
        for _ in 0..5 {
            gba.run_frame();
        }
        let early = gba.peek32(0x0300_0000);
        for _ in 0..5 {
            gba.run_frame();
        }
        // Two channels at once may starve the CPU as on hardware; what matters is that frames keep coming.
        if channels.len() == 1 {
            assert!(gba.peek32(0x0300_0000) > early, "the CPU is stuck");
        }
    }
}

#[test]
fn damaged_snapshots_never_panic() {
    let mut random = Random(0x5EED_5EED);
    for (code, marker) in CARTS {
        let mut gba = Gba::new(rom(code, marker), None, true);
        gba.run_frame();
        let good = gba.snapshot();
        for round in 0..150 {
            let mut bad = good.clone();
            for _ in 0..random.below(40) + 1 {
                // Most of the state is RAM; the interesting fields are at the beginning and the end.
                let at = match random.below(3) {
                    0 => random.below(400),
                    1 => bad.len() - 1 - random.below(12_000.min(bad.len())),
                    _ => random.below(bad.len()),
                };
                bad[at] = match random.below(4) {
                    0 => 0xFF,
                    1 => 0x80,
                    2 => 0,
                    _ => random.next() as u8,
                };
            }
            if round % 10 == 0 {
                bad.truncate(random.below(bad.len()));
            }
            if gba.restore(&bad) {
                gba.run_frame();
                let _ = gba.save_state();
            }
            assert!(gba.restore(&good), "a good state must be loadable");
        }
    }
}

#[test]
fn any_save_file_can_be_imported() {
    let mut random = Random(0xFEED_F00D);
    let lengths = [
        0, 1, 511, 512, 8192, 8193, 0x8000, 0x8010, 0x1_0000, 0x2_0000, 0x2_0010, 139_264,
    ];
    let magics: [&[u8]; 4] = [b"", b"ARDS\x00", b"SharkPortSave", b"SGEmu"];
    for (code, marker) in CARTS {
        for &len in &lengths {
            for magic in magics {
                let mut bytes = random.bytes(len);
                let n = magic.len().min(bytes.len());
                bytes[..n].copy_from_slice(&magic[..n]);
                let mut gba = Gba::new(rom(code, marker), None, true);
                gba.load_save(&bytes);
                gba.run_frame();
            }
        }
    }
}
