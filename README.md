<div align="center">

<img src="site/assets/logo.svg" alt="Kvarz" width="128">

# Kvarz

### A clean, fast Game Boy Advance emulator written in 100 % safe Rust

Sharp pixels · rewind · gameplay recording with optional mic · saves from other emulators · remappable keys · 14 languages

[![CI](https://github.com/dxavvv/kvarz-gba/actions/workflows/ci.yml/badge.svg)](https://github.com/dxavvv/kvarz-gba/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/dxavvv/kvarz-gba?include_prereleases&color=3fd0c4)](https://github.com/dxavvv/kvarz-gba/releases/latest)
[![License: GPL-3.0](https://img.shields.io/badge/license-GPL--3.0-3fd0c4)](#license)
![Rust 2024](https://img.shields.io/badge/rust-2024%20edition-orange)
![unsafe: forbidden](https://img.shields.io/badge/unsafe-forbidden-brightgreen)

[**⬇ Download**](https://github.com/dxavvv/kvarz-gba/releases/latest) ·
[Website](https://dxavvv.github.io/kvarz-gba/) ·
[Features](#features) ·
[Quick start](#quick-start) ·
[Accuracy](#accuracy-and-known-limitations) ·
[Architecture](docs/ARCHITECTURE.md)

<br>

<img src="site/assets/ui-mic.png" alt="Kvarz with the side panel, recording controls and microphone armed" width="900">

</div>

> **Kvarz ships no commercial games and no console BIOS** — it runs the games *you* own, and a built-in replacement BIOS means there is nothing else to install. Screenshots in this repository use freely licensed homebrew test ROMs.

## Why Kvarz?

Most emulators are either accurate-but-austere or pretty-but-sloppy. Kvarz aims at both: **verified against hardware test suites**, and **pleasant to actually use** — one consistent dark interface, crisp picture at any size, and the little things (recording, rewind, key remapping) built in rather than bolted on. The whole thing is plain safe Rust — the compiler enforces `unsafe_code = "forbid"` for every crate — so it is also meant to be a codebase you can read.

## Features

| | |
|---|---|
| 🔍 **Sharp pixels** | Whole-number upscaling plus a linear filter for the fractional remainder: crisp at any window size, always 3:2. An optional blurred "ambient" fill from the game's own colours replaces black bars. |
| 🎨 **Display filters** | Scanlines, an LCD grid and Scale2x pixel-art smoothing (*Settings → Video*). Screenshots and recordings stay unfiltered. |
| 🎙 **Recording + mic** | One click or `F8` records to a standard AVI (MJPEG video + PCM audio — no ffmpeg needed). The **microphone is muted by default**; arm it with the mic button (`F7`) to mix your voice into the recording, with a live level meter. |
| ⏪ **Rewind & turbo** | Hold `R` to rewind ~40 s. Turbo ×2…×16 or uncapped. Pacing is driven by an exact clock — 59.7 FPS, not "about 60". |
| 💾 **Saves from other emulators** | Battery saves from mGBA, VBA/VBA-M, No$GBA, DeSmuME, RetroArch and flashcarts are recognised ([details](#save-files)). |
| ⌨ **Remappable keys** | Every console button and shortcut can be rebound; clashes are swapped automatically. Gamepads work out of the box and their buttons can be remapped too. |
| 🔗 **Link cable (experimental)** | Two Kvarz instances can be linked over the network (*Tools → Link cable*): Normal 8/32-bit and Multi-Player modes, one frame of added latency. See the limitations below. |
| 📳 **Rumble** | Games with a rumble cartridge (Drill Dozer, WarioWare: Twisted!) vibrate a gamepad that supports it. |
| 🌀 **Cartridge sensors** | The gyro of WarioWare: Twisted!, the tilt sensor of Yoshi Topsy-Turvy and Koro Koro Puzzle (keys `J` `L` `I` `K` or the right stick) and the sunlight sensor of Boktai (`[` `]`). Built from the documented hardware protocol; not yet tried with the games themselves. |
| 🗂 **Save states & cheats** | 9 slots with thumbnails, CRC-checked so a wrong-game or corrupted state is refused. CodeBreaker, GameShark and Action Replay codes, typed or pasted in *Tools → Cheat codes*. |
| ▶ **Continue where you left off** | Closing a game keeps your exact spot; the start screen shows its last picture with a *Continue* button. It disappears if the game has a newer save, so it can't roll back your progress. |
| 🩹 **ROM hacks & translations** | IPS, UPS and BPS patches are applied on the fly — the ROM on disk is never modified ([details](#rom-patches)). |
| 🌍 **14 languages** | English (default), 中文, Español, Français, Italiano, Português, Deutsch, Nederlands, Svenska, Polski, 日本語, 한국어, Русский and Türkçe — switch any time from *View → Language*, *Settings*, or the start screen; the [website](https://dxavvv.github.io/kvarz-gba/) has the same switcher. |
| 🖥 **Polished UI** | Start screen with recent games, side panel, fullscreen with a floating HUD, settings, built-in CPU / palette / VRAM-tile / layer inspectors. |
| 🦀 **Readable code** | Zero `unsafe` in the whole workspace, a platform-independent core, 200+ unit tests, hardware-test integration. |

## Screenshots

<table>
<tr>
<td width="50%"><img src="site/assets/ui-welcome.png" alt="Start screen"><br><sub><b>Start screen</b> — drop a <code>.gba</code> or <code>.zip</code> on the window</sub></td>
<td width="50%"><img src="site/assets/ui-settings.png" alt="Settings"><br><sub><b>Settings</b> — scaling, ambient fill, colour correction…</sub></td>
</tr>
<tr>
<td width="50%"><img src="site/assets/ui-help.png" alt="Key bindings"><br><sub><b>Key bindings</b> — click a key, press the new one</sub></td>
<td width="50%"><img src="site/assets/ui-debug.png" alt="CPU registers and VRAM tiles"><br><sub><b>Inspectors</b> — CPU registers and VRAM tiles</sub></td>
</tr>
</table>

## Quick start

**Prebuilt:** download the archive for your system from the [latest release](https://github.com/dxavvv/kvarz-gba/releases/latest) — `kvarz-windows-x86_64.zip`, `kvarz-linux-x86_64.tar.gz` or `kvarz-macos-arm64.tar.gz` (Apple Silicon) — extract it and run `kvarz.exe` / `./kvarz`, then drop a `.gba` (or a `.zip` containing one) on the window. The Linux and macOS builds come straight from CI and have not been tested by hand yet; on macOS, right-click → Open the first time (the app isn't notarised).

**From source** (recent stable Rust; on Linux also install `libasound2-dev` and `libudev-dev`):

```sh
git clone https://github.com/dxavvv/kvarz-gba
cd kvarz-gba
cargo run --release -p kvarz-desktop -- path/to/game.gba
```

With no argument you get the start screen (open button, recent games, drag-and-drop). Game Boy / Game Boy Color ROMs are detected and refused with a clear message.

### Controls

Keyboard or gamepad. Default keyboard layout: arrows = D-pad, `X` = A, `Z` = B, `A` = L, `S` = R, `Enter` = Start, `Backspace` = Select.

**Every key is remappable** — *Help → Controls* (or *Settings → Key bindings*): click a key, press the new one. A key that is already taken is swapped with its owner, so there are never conflicts; `1`–`9`, `Esc` and `Ctrl+O` are fixed. Bindings are stored in `kvarz.ini`.

| Default key | Action |
|---|---|
| `Tab` / `Space` | turbo (hold / toggle); ×2…×16 or uncapped in settings |
| `R` (hold) | rewind |
| `P` / `N` | pause / frame advance |
| `F2` | reset |
| `F5` / `F9`, `1`–`9` | save / load state, choose slot |
| `F3` | cheats on / off |
| `C` / `B` | LCD colour correction / frame blending |
| `M` | mute |
| `J` `L` `I` `K` | tilt / rotate (cartridges with a motion sensor) |
| `[` `]` | less / more sunlight (Boktai) |
| `F12` | screenshot |
| `F8` | start / stop recording |
| `F7` | microphone on / muted (affects recordings only) |
| `F11` / double-click, `Esc` | fullscreen / leave it |
| `F1` | side panel |
| `Ctrl+O` | open ROM |

On a gamepad `R2` holds turbo and `L2` rewinds; save / load state, pause, turbo toggle and screenshot can be assigned in the same window (`Delete` clears an assignment).

<details>
<summary><b>Command-line options</b></summary>

| Option | Meaning |
|---|---|
| `--resume` | continue where the last session ended |
| `--patch <file>` | apply an IPS / UPS / BPS patch (default `<rom>.bps`, `.ups` or `.ips` if present) |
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
| `--ui-shot f.png` `--ui-frames N` `--open settings,cpu,tiles` | window screenshots (used for the images here) |

Cheats can be edited in the window (*Tools → Cheat codes*, saved as `<rom>.cht`). Cheat files: one code per line, comments after `#`, `;` or `//`. Two formats, told apart by their length:

* **CodeBreaker**, unencrypted (8+4 hex digits, e.g. `82025840 0044`): writes (`3`, `8`), OR / AND / add (`2`, `6`, `E`), series (`4`), conditions (`7`, `A`, `B`, `C`, `F`) and *while these buttons are held* (`D0000020`). Enable codes (`0`, `1`) are skipped. Byte lists (`5`) and encrypted codes (`9`) are not supported and reported as an error.
* **GameShark / Action Replay** (8+8), pasted encrypted the way they are usually published: GameShark v1/v2 (writes, `D` and `E` conditions) and Action Replay v3 (writes and fills, pointer writes, add, slides, I/O writes, conditions with `ELSE` / `ENDIF`) and the ROM patches of both (such as "walk through walls"), undone when cheats are switched off. Which device a line belongs to is detected from its contents. Decrypted GameShark codes work too: `0AAAAAAA 000000VV` 8-bit, `1AAAAAAA 0000VVVV` 16-bit, `2AAAAAAA VVVVVVVV` 32-bit. `DEADFACE` re-seeding and device buttons are not supported.

</details>

### Recording and the microphone

Recordings go to `Videos/Kvarz` as AVI: MJPEG 4:4:4 video upscaled by a whole factor (default ×3 = 720×480) and PCM 48 kHz stereo audio. They run at normal speed only — turbo, pause and rewind pause the recording so picture and sound can't drift. Encoding happens on its own thread and the file is finalised on stop, game close and exit (≈1.9 GB limit, AVI uses 32-bit offsets).

The microphone is **off by default and its input stream isn't even opened** until you arm it. Once armed, your voice is mixed into the recording's audio track only (never into the speakers, so there is no feedback). Sensitivity is adjustable from 0 to 200 % in the settings.

### ROM patches

ROM hacks and fan translations are usually shared as patch files. Give the patch the same name as the ROM and keep the two together — `game.gba` + `game.ups` — then open the ROM as usual (or drop the patch itself on the window). Kvarz patches a copy in memory, so the file on disk stays as it was.

* **IPS, UPS and BPS** are supported. If several exist, BPS wins over UPS, and UPS over IPS.
* UPS and BPS carry checksums: a patch made for another version of the game is refused with a message, and a ROM that already contains the patch is started as it is. IPS has no checksums, so make sure you have the version its author asks for.
* A patched game saves to `game.patched.sav` (and `game.patched.ss1`…), so a hack can't overwrite your progress in the original. To carry a save over, copy `game.sav` to `game.patched.sav`.

### Save files

The save next to the ROM (`game.sav`; `.srm` and `.dsv` are also looked for) is recognised whichever emulator created it:

* raw `.sav` / `.srm` dumps (mGBA, VBA-M, NanoBoyAdvance, RetroArch, flashcarts, EverDrive),
* dumps with an appended RTC block (mGBA / VBA, +16 bytes) or padded to 64 / 128 KiB,
* the No$GBA container (`NocashGbaBackupMedia`, including RLE-compressed),
* DeSmuME `.dsv` (footer marker),
* the 136 KiB libretro/VBA layout,
* chip type (SRAM 32 KiB, Flash 64/128 KiB, EEPROM 512 B / 8 KiB) is detected from SDK markers in the ROM, or guessed from the file size for homebrew.

The log says which format was detected; saves are always written back as plain raw files. Only battery saves are imported — other emulators' *save states* use incompatible formats.

> **Honest caveat:** the No$GBA RLE byte order and the libretro layout follow documentation, but were not checked against real files from those emulators (the tests use synthetic data built from the specs). If one of your saves doesn't load, please [open an issue](https://github.com/dxavvv/kvarz-gba/issues).

### Windows says "unknown publisher" / SmartScreen

Kvarz is a small free project and its `.exe` is **not code-signed** (a signing certificate costs money), so Windows SmartScreen may show *"Windows protected your PC"* the first time. That is a reputation warning, not a detection. Click **More info → Run anyway**. You can verify the download against the `SHA256SUMS.txt` attached to each release (`certutil -hashfile kvarz-windows-x86_64.zip SHA256`), and the binary is built from this repository by the public [release workflow](.github/workflows/release.yml), so you can also just build it yourself.

### Do I need a BIOS?

**No.** Kvarz includes a built-in replacement BIOS (high-level emulation, written from public documentation) and that is what runs by default — there is nothing to download or place anywhere. The real GBA BIOS is Nintendo's copyrighted code, so Kvarz can't ship it.

If you want the real one (a 16 KiB dump from your own console, usually `gba_bios.bin`): *File → Choose BIOS file…*, *Settings → BIOS file*, or `--bios <file>`. It takes effect the next time you open a game; with *Skip the logo animation* turned off you also get the real boot logo. Files that aren't exactly 16 KiB are refused with a message. Only the built-in BIOS is exercised by the test suites here — no real BIOS image was available to verify that path.

## Accuracy and known limitations

Kvarz is tested against community suites and real-hardware measurements:

* [jsmolka/gba-tests](https://github.com/jsmolka/gba-tests): ARM, Thumb, memory, NES-style, save (SRAM/Flash/EEPROM) and BIOS tests all report *All tests passed*.
* [DenSinH/FuzzARM](https://github.com/DenSinH/FuzzARM): thousands of generated ARM/Thumb sequences match hardware.
* [nba-emu/hw-test](https://github.com/nba-emu/hw-test): timers, IRQ and DMA latency, DMA latch and burst behaviour, VRAM mirrors, PPU register latching. A few of the hardest cycle-exact cases (e.g. `haltcnt` ROM timing, off by a couple of cycles) still differ.
* [mgba-emu/suite](https://github.com/mgba-emu/suite): **6997 of 7002** checks pass: every section is complete except the edge cases (7/12). Those five compare cycle counts of the test's own code, and the build we use (compiled with newer tools) doesn't have the instruction sequence its expected values were recorded with; [details](docs/ARCHITECTURE.md). The visual video tests are not scored.

Known limitations:

* Link cable: implemented as a frame-lockstep TCP link (2 players; Normal 8/32-bit and Multi-Player, no UART / JOY BUS, no multiboot from another console's ROM). The reply arrives about one frame late, so games with tight serial timing may fail to connect. Verified with unit tests, an end-to-end test that runs two cores with small ARM programs over a real TCP socket, and two real app instances (`--link-host <port>` / `--link-join <addr>` start a link from the command line) — but not with commercial two-player games yet. Hosting opens a TCP port, so use it with people you trust.
* BIOS is HLE (a real one can be supplied). Its sound-driver SWIs (0x1A–0x1E, 0x20+) are not implemented — nearly all games ship their own driver (m4a/MP2K) and don't need them. `Div`, `Sqrt` and `ArcTan` take as long as on hardware; the cycle cost of the other calls (`CpuSet` and the decompression routines among them) is only approximate.
* Cartridge hardware: RTC, rumble, gyro, tilt and solar sensor. Rumble and the sensors are tested against the documented protocol only, not with a real gamepad or the games. No e-Reader or other cartridge accessories.
* Sprites are rendered from the current OAM/VRAM state (hardware fetches them a line earlier); windows are range compares rather than the hardware's state machine.
* Translations were written without native review — corrections are welcome. Source comments cite the relevant GBATEK sections.
* The left stick always acts as the D-pad (it can't be rebound).

More detail in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Building and testing

```sh
cargo build --release -p kvarz-desktop      # target/release/kvarz(.exe)
cargo test --workspace                      # unit + system tests
cargo clippy --all-targets -- -D warnings
```

Conformance ROMs and hardware tests are opt-in via environment variables; see [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md#testing).

## Project layout

```
crates/
├─ gba-core/        the emulator core — CPU, bus, PPU, APU, cartridge, saves, BIOS (no unsafe, no platform deps)
└─ kvarz-desktop/   the `kvarz` app — egui UI, audio, gamepads, recording, microphone
site/               the GitHub Pages website (static; English by default, 14 languages via a switcher)
tools/              helper scripts (CJK font subsetting, website translation check)
docs/               architecture notes
```

## Roadmap

- [x] Translations (14 languages)
- [x] Gamepad remapping
- [ ] Native-speaker review of the translations
- [x] Link cable (SIO) over the network (experimental)
- [x] Rumble, display filters
- [ ] Test the link cable with real two-player games
- [x] Cartridge sensors (gyro, tilt, sunlight)
- [ ] e-Reader
- [x] No stray console window on Windows
- [x] ROM patches (IPS, UPS, BPS)
- [x] Continue where you left off
- [ ] Verified Linux and macOS release builds

## Contributing

Bug reports with a save state or a `--keys` script are gold. Please **don't attach commercial ROMs** — name the game and region instead. Run `cargo fmt`, `cargo clippy --all-targets -- -D warnings` and `cargo test --workspace` before sending a pull request. Contributions are accepted under the project license (GPL-3.0).

## Legal

Kvarz is an emulator. It does not contain, distribute or help you obtain commercial ROMs or the console BIOS — please play games you own. It is an independent project, not affiliated with or endorsed by Nintendo; "Game Boy Advance" is a trademark of Nintendo.

## License

Copyright (C) 2026 dxavvv.

Kvarz is free software licensed under the **GNU General Public License, version 3** ([LICENSE](LICENSE)). You may use, study, modify and share it, but anyone who distributes a modified version (or a program built on Kvarz) must publish the complete source under the same license and keep the copyright notices.

Third-party crates ([egui](https://github.com/emilk/egui), [cpal](https://github.com/RustAudio/cpal), [gilrs](https://gitlab.com/gilrs-project/gilrs), [rfd](https://github.com/PolyMeilex/rfd), [jpeg-encoder](https://github.com/vstroebel/jpeg-encoder), [zip](https://github.com/zip-rs/zip2), [chrono](https://github.com/chronotope/chrono)) keep their own (GPL-compatible) licenses; `gilrs` is MPL-2.0. egui bundles fonts under their own permissive licenses, and small subsets of [Noto Sans SC, JP and KR](https://github.com/notofonts/noto-cjk) (SIL Open Font License 1.1, see [crates/kvarz-desktop/assets/OFL.txt](crates/kvarz-desktop/assets/OFL.txt)) are embedded for the Chinese, Japanese and Korean interfaces (rebuilt with `tools/subset_font.py`).

## Acknowledgements

The community that documents this hardware: [GBATEK](https://problemkaputt.de/gbatek.htm) by Martin Korth, and the test suites by Julian Smolka (jsmolka), DenSinH and the NanoBoyAdvance team (nba-emu). Kvarz is an original implementation written from public documentation, with three exceptions, all marked in the source: the carry flag after multiplications (an algorithm by zaydlang and calc84maniac, ported from [NanoBoyAdvance](https://github.com/nba-emu/NanoBoyAdvance)), the rules by which the cartridge prefetch buffer gives up the bus (also after NanoBoyAdvance) and the timing model of the BIOS math calls (after [mGBA](https://github.com/mgba-emu/mgba), MPL-2.0).

---

<div align="center"><sub>Named after <i>kwarc</i>, Polish for quartz — the crystal that clocks the ARM7TDMI at 16.78 MHz.</sub></div>
