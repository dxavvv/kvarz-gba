<div align="center">

<img src="site/assets/logo.svg" alt="Kvarz" width="120">

# Kvarz

**A clean, fast Game Boy Advance emulator written in 100 % safe Rust.**

[![CI](../../actions/workflows/ci.yml/badge.svg)](../../actions/workflows/ci.yml)
[![License: GPL-3.0](https://img.shields.io/badge/license-GPL--3.0-3fd0c4)](#license)
![Rust](https://img.shields.io/badge/rust-2024%20edition-orange)
![unsafe](https://img.shields.io/badge/unsafe-forbidden-brightgreen)

[**Download**](../../releases/latest) · [Features](#features) · [Quick start](#quick-start) · [Accuracy](#accuracy-and-known-limitations) · [Architecture](docs/ARCHITECTURE.md)

<img src="site/assets/game-tests.png" alt="Kvarz running a test ROM" width="860">

</div>

> Kvarz (from *kwarc*, Polish for quartz) is named after the crystal that clocks the ARM7TDMI at 16.78 MHz.
> Screenshots here use freely licensed homebrew test ROMs. **Kvarz ships no commercial games and no console BIOS.**

## Features

| | |
|---|---|
| **Sharp pixels** | Whole-number upscaling plus a linear filter for the fractional remainder: crisp at any window size, always 3:2. A blurred "ambient" fill of the game's own colours replaces black bars. |
| **Recording** | One click or `F8` writes a standard AVI (MJPEG video + PCM audio, no ffmpeg needed). Optional **microphone** is muted by default — click the mic button (`F7`) to mix your voice in, with a live level meter. |
| **Rewind & turbo** | Hold `R` to rewind ~40 s. Turbo ×2…×16 or uncapped. Exact-clock pacing gives 59.7 FPS rather than "about 60". |
| **Saves from other emulators** | Battery saves from mGBA, VBA/VBA-M, No$GBA, DeSmuME, RetroArch and flashcarts are recognised. See [below](#save-files). |
| **Save states & cheats** | 9 slots with thumbnails, CRC-checked. GameShark / Action Replay raw codes. |
| **Polished UI** | One consistent dark style: start screen with recent games, side panel, fullscreen with a floating HUD, settings, built-in CPU/VRAM inspectors, gamepad support. |
| **Readable code** | Zero `unsafe` in the whole workspace (compiler-enforced), a platform-independent core, hundreds of unit tests. |

<details>
<summary><b>More screenshots</b></summary>

| | |
|---|---|
| ![Start screen](site/assets/ui-welcome.png) | ![Microphone armed](site/assets/ui-mic.png) |
| ![Settings](site/assets/ui-settings.png) | ![Debug windows](site/assets/ui-debug.png) |

</details>

## Quick start

**Prebuilt:** grab `kvarz-windows-x86_64.zip` from the [latest release](../../releases/latest), unzip, run `kvarz.exe`, then drop a `.gba` (or a `.zip` containing one) on the window.

**From source** (recent stable Rust; on Linux also `libasound2-dev` and `libudev-dev`):

```
cargo run --release -p kvarz-desktop -- path/to/game.gba
```

With no argument you get the start screen (open button, recent games, drag-and-drop). Game Boy / Game Boy Color ROMs are detected and rejected with a clear message.

### Controls

Keyboard or gamepad. Default keyboard layout: arrows = D-pad, `X` = A, `Z` = B, `A` = L, `S` = R, `Enter` = Start, `Backspace` = Select.

**Every key is remappable** — *Help → Controls* (or *Settings → Key bindings*): click a key, press the new one. A key that is already taken is swapped with its owner, so there are never conflicts; `1`–`9`, `Esc` and `Ctrl+O` are fixed. Bindings are stored in `kvarz.ini`.

| Key | Action |
|---|---|
| `Tab` / `Space` | turbo (hold / toggle); ×2…×16 or uncapped in settings |
| `R` (hold) | rewind |
| `P` / `N` | pause / frame advance |
| `F2` | reset |
| `F5` / `F9`, `1`–`9` | save / load state, choose slot |
| `F3` | cheats on / off |
| `C` / `B` | LCD colour correction / frame blending |
| `-` `=` / `M` | volume / mute |
| `F12` | screenshot |
| `F8` | start / stop recording |
| `F7` | microphone on / muted (affects recordings only) |
| `F11` / double-click, `Esc` | fullscreen / leave it (shortcuts below are the defaults) |
| `F1` | side panel |
| `Ctrl+O` | open ROM |

### Command line

| Option | Meaning |
|---|---|
| `--bios <file>` | use a real BIOS (default: built-in replacement) |
| `--skip-intro` | with a real BIOS: skip the logo animation |
| `--scale 1…8` | initial window scale (default 4) |
| `--no-audio` | disable sound |
| `--cheats <file>` | cheat codes (default `<rom>.cht` if present) |
| `--turbo N` | start in turbo ×N (`0` = uncapped) |
| `--record out.avi` | start recording immediately |
| `--mic` | arm the microphone immediately |
| `--fullscreen` | start fullscreen |
| `--headless N` `--screenshot f.png` `--wav f.wav` | run N frames without a window (testing) |
| `--keys "120+10=start"` | scripted key presses (testing) |
| `--ui-shot f.png` `--ui-frames N` `--open settings,cpu,tiles` | window screenshots (used for these images) |

Cheat files: one code per line (`0AAAAAAA 000000VV` 8-bit, `1AAAAAAA 0000VVVV` 16-bit, `2AAAAAAA VVVVVVVV` 32-bit), comments after `#`, `;` or `//`.

### Recording and the microphone

Recordings go to `Videos/Kvarz` as AVI: MJPEG 4:4:4 video upscaled by a whole factor (default ×3 = 720×480) and PCM 48 kHz stereo audio. They run at normal speed only — turbo, pause and rewind pause the recording so picture and sound can't drift. Encoding happens on its own thread and the file is finalised on stop, game close and exit (≈1.9 GB limit, AVI uses 32-bit offsets).

The microphone is **off by default and its input stream isn't even opened** until you arm it. Once armed, your voice is mixed into the recording's audio track only (never into the speakers, so there is no feedback). Sensitivity is adjustable from 0 to 200 % in the settings.

### Save files

The save next to the ROM (`game.sav`; `.srm` and `.dsv` are also looked for) is recognised whichever emulator created it:

* raw `.sav` / `.srm` dumps (mGBA, VBA-M, NanoBoyAdvance, RetroArch, flashcarts, EverDrive),
* dumps with an appended RTC block (mGBA / VBA, +16 bytes) or padded to 64 / 128 KiB,
* the No$GBA container (`NocashGbaBackupMedia`, including RLE-compressed),
* DeSmuME `.dsv` (footer marker),
* the 136 KiB libretro/VBA layout,
* chip type (SRAM 32 KiB, Flash 64/128 KiB, EEPROM 512 B / 8 KiB) is detected from SDK markers in the ROM, or guessed from the file size for homebrew.

The log says which format was detected; saves are always written back as plain raw files. Only battery saves are imported — other emulators' *save states* use incompatible formats.

> **Honest caveat:** the No$GBA RLE byte order and the libretro layout follow documentation, but were not checked against real files from those emulators (the tests use synthetic data built from the specs). If one of your saves doesn't load, please open an issue.

### Do I need a BIOS?

**No.** Kvarz includes a built-in replacement BIOS (high-level emulation, written from public documentation) and that is what runs by default — there is nothing to download or place anywhere. The real GBA BIOS is Nintendo's copyrighted code, so Kvarz can't ship it.

If you want the real one (a 16 KiB dump from your own console, usually `gba_bios.bin`): *File → Choose BIOS file…*, *Settings → BIOS file*, or `--bios <file>`. It takes effect the next time you open a game; with *Skip the logo animation* turned off you also get the real boot logo. Files that aren't exactly 16 KiB are refused with a message. Only the built-in BIOS is exercised by the test suites here — no real BIOS image was available to verify that path.

## Accuracy and known limitations

Kvarz is tested against community suites and real-hardware measurements:

* [jsmolka/gba-tests](https://github.com/jsmolka/gba-tests): ARM, Thumb, memory, NES-style, save (SRAM/Flash/EEPROM) and BIOS tests all report *All tests passed*.
* [DenSinH/FuzzARM](https://github.com/DenSinH/FuzzARM): thousands of generated ARM/Thumb sequences match hardware.
* [nba-emu/hw-test](https://github.com/nba-emu/hw-test): timers, IRQ and DMA latency, DMA latch and burst behaviour, VRAM mirrors, PPU register latching. A few of the hardest cycle-exact cases (e.g. `haltcnt` ROM timing, off by a couple of cycles) still differ.

Known limitations:

* No real link cable (SIO): the serial port behaves like a lone console.
* BIOS is HLE (a real one can be supplied). Its sound-driver SWIs (0x1A–0x1E, 0x20+) are not implemented — nearly all games ship their own driver (m4a/MP2K) and don't need them. SWI cycle costs are tuned to `CpuSet`, so demos that time *other* BIOS functions will see slightly different numbers.
* No GPIO devices apart from the RTC (no Boktai solar sensor, gyro, rumble).
* Sprites are rendered from the current OAM/VRAM state (hardware fetches them a line earlier); windows are range compares rather than the hardware's state machine.
* The interface is English-only for now; source comments are in Polish (they cite the relevant GBATEK sections).
* The Windows build opens a console window alongside the GUI.

More detail in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Building and testing

```
cargo build --release -p kvarz-desktop      # target/release/kvarz(.exe)
cargo test --workspace                      # unit + system tests
cargo clippy --all-targets -- -D warnings
```

Conformance ROMs and hardware tests are opt-in via environment variables; see [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md#testing).

## Legal

Kvarz is an emulator. It does not contain, distribute or help you obtain commercial ROMs or the console BIOS — please play games you own. It is an independent project, not affiliated with or endorsed by Nintendo; "Game Boy Advance" is a trademark of Nintendo.

## License

Copyright (C) 2026 dxavvv.

Kvarz is free software licensed under the **GNU General Public License, version 3** ([LICENSE](LICENSE)). You may use, study, modify and share it, but anyone who distributes a modified version (or a program built on Kvarz) must publish the complete source under the same license and keep the copyright notices. Contributions are accepted under the same license.

Third-party crates ([egui](https://github.com/emilk/egui), [cpal](https://github.com/RustAudio/cpal), [gilrs](https://gitlab.com/gilrs-project/gilrs), [rfd](https://github.com/PolyMeilex/rfd), [jpeg-encoder](https://github.com/vstroebel/jpeg-encoder), [zip](https://github.com/zip-rs/zip2), [chrono](https://github.com/chronotope/chrono)) keep their own (GPL-compatible) licenses; `gilrs` is MPL-2.0. egui bundles fonts under their own permissive licenses.

## Acknowledgements

The community that documents this hardware: [GBATEK](https://problemkaputt.de/gbatek.htm) by Martin Korth, and the test suites by Julian Smolka (jsmolka), DenSinH and the NanoBoyAdvance team (nba-emu). Kvarz is an original implementation written from public documentation; no source code from other emulators is included.
