# Kvarz — architecture and testing

> Source comments throughout the code base are in Polish and cite the [GBATEK](https://problemkaputt.de/gbatek.htm) section they implement.

## Layout

```
crates/
├─ gba-core/            the emulator core — no platform dependencies, no `unsafe`
│  └─ src/
│     ├─ cpu/           ARM7TDMI: modes, PSRs, banked registers, ALU, ARM and Thumb decoders
│     ├─ bus.rs         `Bus` trait (+ `FlatBus` for tests)
│     ├─ sysbus.rs      memory map, I/O registers, IRQ, timers, DMA, wait-states
│     ├─ ppu.rs         modes 0–5, sprites (incl. affine), windows, blending, mosaic
│     ├─ apu.rs         4 PSG channels + Direct Sound A/B, mixer
│     ├─ cart.rs        ROM, SRAM, Flash 64/128 KiB, EEPROM 512 B / 8 KiB
│     ├─ gpio.rs        cartridge pins and sensors: rumble, gyro, sunlight, tilt
│     ├─ savefile.rs    importing saves from other emulators (see README)
│     ├─ cheats.rs      cheat codes: CodeBreaker, GameShark, Action Replay (cheats/devices.rs)
│     ├─ rtc.rs         S-3511 real-time clock (Pokémon R/S/E, …)
│     ├─ state.rs       save states (header + CRC) and the rewind buffer (XOR deltas)
│     ├─ bios.rs        replacement BIOS: SWI implemented in Rust + IRQ vector
│     └─ gba.rs         `Gba` — step / run_frame / framebuffer / drain_audio
└─ kvarz-desktop/       the `kvarz` binary
   └─ src/
      ├─ app.rs         egui application: menus, side panel, settings, fullscreen HUD
      ├─ emu.rs         emulation thread, exact frame pacing, command/event channels
      ├─ audio.rs       cpal output with a device-side PI controller for the queue
      ├─ mic.rs         cpal input (opened only when the microphone is armed)
      ├─ record.rs      encoder thread, resamplers, microphone mixer
      ├─ avi.rs         AVI (MJPEG + PCM) muxer, no external tools
      ├─ i18n.rs        interface languages: `t("English text")` lookups into lang/strings.tsv
      ├─ widgets.rs     painted icons and the shared widget kit
      └─ theme.rs       colours, radii, spacing — the single source of the look
```

The core takes a ROM and button state and returns a 240×160 `0x00RRGGBB` frame plus stereo `f32` audio at 65 536 Hz. Everything else — windows, sound devices, files — lives in the frontend.

## Translations

The English text is the key: the UI calls `t("Open ROM…")` or `tf("Slot {0}", &[&n])` and `lang/strings.tsv` maps it to the other thirteen languages (columns `en zh es fr it pt de nl sv pl ja ko ru tr`). A missing entry falls back to English. Unit tests check that every row has all fourteen columns, that `{N}` parameters match the English text, and that every `t()`/`tf()` literal in the sources has a row (and vice versa), so adding a string without translating it fails `cargo test`. The Chinese, Japanese and Korean glyphs come from small subsets of Noto Sans (`tools/subset_font.py` rebuilds them from those columns). Core error messages stay in English. The website works the same way: English in `site/index.html`, other languages in `site/translations.js`, verified by `tools/check_site_i18n.js`.

## Key decisions

* **Pipeline.** R15 during an instruction has the exact hardware value (A+8 / A+4) and the A+8 opcode is fetched *before* instruction A executes, so self-modifying code right in front of the PC behaves as on hardware.
* **Register banking.** Visible R0–R15 live in a single array; on a mode change R8–R14 are swapped with the bank's drawers. A register access is plain indexing.
* **BIOS.** The original BIOS is not included. `SWI` calls are implemented in Rust (division, square root, arctan, CpuSet/FastSet, LZ77/RLE/Huffman decompression, BitUnPack, affine matrices, Halt/IntrWait/VBlankIntrWait…). `IntrWait` halts the CPU and rewinds the PC to the `SWI`, so after an interrupt it re-checks its flags exactly like the real routine. The IRQ dispatcher at `0x18` is byte-for-byte the original behaviour. A call costs about as much time as in the real BIOS: the dispatcher reads the function number from the caller, and `Div`, `Sqrt` and `ArcTan` take longer or shorter depending on their arguments. A real BIOS can be supplied with `--bios`.
* **Peripheral clock.** An I/O access synchronises timers and PPU to the moment of the access (a read sees the state before the access cycle, a write lands after it). A newly enabled timer starts after 1 cycle; an IRQ reaches the CPU 3 cycles after the exact moment it was raised; `HALTCNT` only works from BIOS code; DMA takes the bus over at the first CPU access at least 2 cycles after its trigger (until then the CPU keeps running), and has separate read/write sequences and a latch. Peripherals sync lazily against a `deadline`, which roughly doubled core speed.
* **Timing.** The bus charges ROM/RAM wait-states from `WAITCNT` (Seq/NonSeq is detected from address continuity); the CPU adds internal cycles. With the prefetch buffer on (`WAITCNT` bit 14), the prefetcher fills an 8-halfword buffer whenever the cartridge bus is free, including internal cycles, DMA between other areas and sleep. An opcode already in the buffer costs 1 cycle, one being fetched costs the rest of its fetch, and a data access to ROM breaks the stream (with a cycle of penalty if a fetch is just finishing).
* **Open bus.** Reading an unused address returns the most recently fetched opcode, or the last value DMA moved if a transfer has just finished.
* **Serial port.** Without a cable, an internal-clock transfer completes in hardware time (data = all ones) and raises its interrupt, so games waiting for a link don't hang. The keypad IRQ is edge-triggered.
* **SOUNDBIAS.** Bits 14–15 change the mixer's sampling period (512…64 cycles) and resolution (9…6 bits).
* **BIOS read protection.** Outside the BIOS a read returns the last instruction fetched from it (a latch), as on hardware; jsmolka's `bios.gba` passes even on the replacement BIOS.
* **Save states.** Every component implements `Snapshot` (hand-written, versioned serialisation, zero dependencies). A file carries a header, the ROM CRC and a checksum, so a state from another game or a corrupted one is rejected without touching the emulator. Rewind keeps the newest state whole and older ones as compressed XOR deltas.
* **PPU.** Scanlines are drawn on demand: pixel `p` is ready at cycle 46 + 4p, and a register/palette/VRAM/OAM write mid-line first draws the pixels before the write. HBlank starts at cycle 1006. BG2/BG3 reference points reload at the start of the next line, and layer-enable bits and forced blank pass through a three-stage DISPCNT latch (cycle 40 of each line). Horizontal OBJ mosaic works on the finished sprite line.
* **DMA and ROM.** The cartridge has an address counter: the first DMA access to ROM is non-sequential, the following ones sequential, and crossing a 128 KiB boundary costs a non-sequential cycle again; a write to ROM sets the counter.
* **Frame pacing.** The pace is set by an exact clock (16 742 706 ns per frame), *not* the sound card's clock — the audio queue is kept near its target by a PI controller on the device side. Recording only runs at 1× speed so audio and video can't drift.
* **Recording.** The emulation thread hands frames and audio (taken before volume scaling) to a separate encoder thread. The microphone is resampled to 48 kHz mono and mixed with a short priming delay and a bounded backlog; clipping is saturating, never wrapping. The AVI writer enforces a 1.9 GB limit because AVI offsets are 32-bit.

## Testing

```
cargo test --workspace                  # unit tests + hand-assembled ARM system tests
```

Conformance ROMs ([jsmolka/gba-tests](https://github.com/jsmolka/gba-tests), MIT):

```
git clone https://github.com/jsmolka/gba-tests
KVARZ_TEST_ROMS=./gba-tests cargo test --release -p gba-core --test jsmolka
```

Hardware measurements taken on a real GBA:

```
git clone https://github.com/nba-emu/hw-test
git clone https://github.com/DenSinH/FuzzARM
KVARZ_HW_TESTS=./hw-test KVARZ_FUZZARM=./FuzzARM cargo test --release -p gba-core --test hwtest
```

The [mGBA test suite](https://github.com/mgba-emu/suite) (MIT) is wired up as a regression guard with a score floor per section. It needs the built ROM (`suite.gba`, available from mGBA's nightly builds):

```
KVARZ_MGBA_SUITE=./suite.gba cargo test --release -p gba-core --test mgba_suite -- --nocapture
```

6997 of its 7002 checks pass. The other five are in "Misc. edge case" and depend on the code the compiler produced for the test, not only on the console. We checked this on the build with devkitARM's newlib 4.6.0.20260123:

* *H-blank bit start* expects exactly 1232 cycles (one line) between two timer reads that follow two identical `Halt` calls. In this build three more one-cycle instructions stand before the second read, so the result is 1235; with those three moved after the read in a copy of the ROM, Kvarz returns the expected 1232. The "Flip" values cannot fit either: the code after flips 2 and 4 is identical, but the expected numbers need it to take a different time.
* *DMA Prefetch* stops a loop when a DMA hits one particular cycle of it, so it depends on the phase in which the loop is entered. The expected value appears when the code before the loop takes 12 cycles less, which the 936 timer count-up checks rule out as an error in `IntrWait`. That this too comes from the compiler is our conclusion, not something we measured on a console.

`hw-test` checks exact timing (timers with start delay, IRQ latency, DMA start delay and latch, HALTCNT/POSTFLG behaviour, VRAM mirrors in bitmap modes, PPU register latching); `FuzzARM` runs thousands of generated ARM/Thumb instruction sequences against hardware results. `KVARZ_EXTRA_ROMS=<dir>` runs a smoke test over any ROM collection — handy for checking homebrew you own.

Frontend diagnostics (also used to produce the screenshots on the website): `--headless N --screenshot x.png`, `--keys "120+10=start"`, `--ui-shot file --ui-frames N`, `--open settings,cpu,tiles`, `KVARZ_PACING_LOG=1`.
