//! # gba-core
//!
//! Core of the **Kvarz** emulator (Game Boy Advance). It contains no I/O
//! and no platform dependencies: the frontend supplies the ROM and the input
//! and collects frames and audio samples.
//!
//! | Module     | Contents                                               |
//! |------------|--------------------------------------------------------|
//! | [`cpu`]    | ARM7TDMI: ARM + Thumb, modes, exceptions               |
//! | [`bus`]    | the `Bus` trait and flat memory for tests              |
//! | [`sysbus`] | memory map, I/O, IRQ, timers, DMA                      |
//! | [`ppu`]    | renderer: modes 0–5, sprites, windows, blending        |
//! | [`apu`]    | 4 PSG channels + Direct Sound                          |
//! | [`cart`]   | ROM, SRAM, Flash, EEPROM, RTC ([`rtc`])                |
//! | [`bios`]   | replacement BIOS (HLE SWI) and the IRQ vector          |
//! | [`state`]  | save states and the rewind buffer                      |
//! | [`gba`]    | everything together: [`gba::Gba`]                      |

pub mod apu;
pub mod bios;
pub mod bus;
pub mod cart;
pub mod cheats;
pub mod cpu;
pub mod gba;
pub mod gpio;
pub mod link;
pub mod ppu;
pub mod rtc;
pub mod savefile;
pub mod state;
pub mod sysbus;

pub use gba::Gba;
