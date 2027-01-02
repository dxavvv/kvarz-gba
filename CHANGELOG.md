# Changelog

## Unreleased

* Accuracy, measured with the mGBA test suite (6687 → 6997 of 7002 checks): the cartridge prefetch buffer works as on hardware, interrupts are timed from the exact moment they are raised, a DMA started by H-blank, V-blank or sound no longer stops the CPU before the transfer begins, and `CpuFastSet`, `Halt` and `IntrWait` take as long as in the real BIOS. The remaining five checks depend on how the suite was compiled (see `docs/ARCHITECTURE.md`).

## 0.2.2

* Gamepad shortcuts: `R2` holds turbo and `L2` rewinds out of the box; save / load state, pause, turbo toggle and screenshot can be assigned in *Help → Controls*.
* Cartridge sensors: the gyro of *WarioWare: Twisted!*, the tilt sensor of *Yoshi Topsy-Turvy* / *Koro Koro Puzzle* (`J` `L` `I` `K` or the right stick) and the sunlight sensor of *Boktai* (`[` `]`).
* Cheats: unencrypted CodeBreaker codes (`82025840 0044`), including conditions, button combinations and series.
* Cheats: encrypted GameShark and Action Replay codes work as they are published, no converting needed. This includes ROM patches such as "walk through walls". Encrypted CodeBreaker codes are still not supported.
* Accuracy: the carry flag after multiply instructions now matches real hardware (all 72 multiply tests of mgba-suite pass, up from 52).
* Accuracy: a read from unmapped memory right after a DMA transfer now sees the value DMA left on the bus.
* Accuracy: the built-in BIOS takes as long as the real one in `Div`, `Sqrt` and `ArcTan` (it used to be the same for any argument), and every BIOS call now costs more or less depending on where it's made from.
* Fixed: a DMA set up to run on every H-blank and longer than a scanline (buggy homebrew, a bad cheat) crashed or froze the emulator.

## 0.2.1

* Cheat codes can be typed or pasted in the app (*Tools → Cheat codes*) and take effect at once; no more creating the `.cht` file by hand.
* *Emulation → Undo loading a state* brings back the game (and its save) as it was before the last load, for when `F9` was pressed by mistake. If the game saved in the meantime, that newer save is kept as `game.sav.bak`.
* Fixed: text fields lost focus immediately, so the link cable's address and port couldn't be typed.
* Fixed: a cheat file saved with a byte order mark (some Windows editors do) was rejected at line 1.

## 0.2.0

* Continue where you left off: closing a game stores the exact spot (`game.resume`), and the start screen offers *Continue* with the last picture (also *Emulation → Continue last session*, `--resume`). Not offered when the game's save is newer than that spot.
* ROM hacks and translations: IPS, UPS and BPS patches named like the ROM (`game.gba` + `game.ups`) are applied in memory, or pass `--patch <file>`, or drop the patch on the window. Checksummed formats refuse the wrong ROM, and patched games keep their own save (`game.patched.sav`) so the original's progress is safe.
* Accuracy, measured with the mGBA test suite (5267 → 6546 of 7002 checks): prescaled timers tick on the shared system divider, `IntrWait` resumes as fast as the real BIOS loop, write-only I/O bits and serial registers read like the hardware, ROM fetches after internal cycles are non-sequential, immediate DMA starts two cycles late, interrupt entry and serial transfer timing fixed, SRAM unaligned reads, and the built-in BIOS now matches the real one in `ArcTan`/`ArcTan2` side effects and `CpuSet` edge cases.
* Windows: no stray console window when started by double-click (command-line use is unchanged), the app and its window have their own icon, and crashes leave a `crash.log` with a message box.
* Interface languages: English (default), 中文, Español, Français, Italiano, Português, Deutsch, Nederlands, Svenska, Polski, 日本語, 한국어, Русский, Türkçe. Switch from *View → Language*, *Settings* or the start screen (or `--lang xx`); the choice is remembered. The website got the same switcher.
* Link cable over TCP (*Tools → Link cable*, experimental): Normal 8/32-bit and Multi-Player between two Kvarz instances in frame lockstep. The host is the cable's "parent" and the client the "child" (SI/SD terminal bits readable by games). Command line: `--link-host <port>`, `--link-join <addr>`. Also fixes SIOCNT halfword writes being decoded with the previous mode byte.
* Cartridge rumble (Drill Dozer, WarioWare: Twisted!) drives gamepad force feedback.
* Display filters (Settings → Video): scanlines, LCD grid and Scale2x pixel-art smoothing. Screenshots and recordings stay unfiltered.
* Gamepad remapping: *Controls* has a second column for the pad — click it, press the new button on the pad; clashes are swapped; saved as `pad_<button>=…` in `kvarz.ini`.
* Fully remappable keyboard: console buttons and all shortcuts, with swap-on-conflict, saved in `kvarz.ini`. Key hints in menus and tooltips follow the bindings.
* Roomier side panel: padding around the contents, a divider line from the game view, wider cards, full-width save-state thumbnails, Save/Load buttons above the grid.
* BIOS: *File → Choose BIOS file…*, clearer settings text, and files that aren't 16 KiB are rejected instead of being loaded.

## 0.1.0

First public release.

* Complete GBA core: ARM7TDMI (ARM + Thumb), PPU modes 0–5 with mid-scanline rendering, APU (PSG + Direct Sound), DMA, timers, RTC, SRAM / Flash / EEPROM, HLE BIOS.
* egui desktop frontend with start screen, side panel, settings, fullscreen HUD, CPU/VRAM inspectors, gamepads.
* Sharp integer scaling with ambient fill, turbo (×2…×16 / uncapped), rewind, 9 save-state slots, cheats.
* AVI recording (MJPEG + PCM) with an optional microphone track.
* Import of battery saves from mGBA, VBA, No$GBA, DeSmuME and libretro.
