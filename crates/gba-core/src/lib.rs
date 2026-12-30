//! # gba-core
//!
//! Rdzeń emulatora **Kvarz** (Game Boy Advance). Nie zawiera żadnego I/O
//! ani zależności od platformy – frontend dostarcza tylko ROM, wejście
//! i odbiera klatki oraz próbki audio.
//!
//! | Moduł      | Zawartość                                              |
//! |------------|--------------------------------------------------------|
//! | [`cpu`]    | ARM7TDMI: ARM + Thumb, tryby, wyjątki                  |
//! | [`bus`]    | trait `Bus` i płaska pamięć do testów                  |
//! | [`sysbus`] | mapa pamięci, I/O, IRQ, timery, DMA                    |
//! | [`ppu`]    | renderer: tryby 0–5, sprity, okna, blending            |
//! | [`apu`]    | 4 kanały PSG + Direct Sound                            |
//! | [`cart`]   | ROM, SRAM, Flash, EEPROM, RTC ([`rtc`])                |
//! | [`bios`]   | zastępczy BIOS (HLE SWI) i wektor IRQ                  |
//! | [`state`]  | save states i bufor przewijania wstecz                 |
//! | [`gba`]    | całość: [`gba::Gba`]                                   |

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
