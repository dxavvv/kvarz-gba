//! Kvarz, a Game Boy Advance emulator. Desktop frontend (egui).

mod app;
mod audio;
mod avi;
mod config;
mod console;
mod debug;
mod emu;
mod i18n;
mod input;
mod keymap;
mod link;
mod mic;
mod patch;
mod png;
mod record;
mod rom;
mod script;
mod theme;
mod video;
mod wav;
mod widgets;

use std::path::{Path, PathBuf};

use gba_core::Gba;
use gba_core::cheats;
use gba_core::ppu::{HEIGHT, WIDTH};

const HELP: &str = "\
Kvarz – Game Boy Advance emulator

USAGE:
    kvarz [rom.gba|rom.zip] [options]     (without a ROM the start screen is shown)

OPTIONS:
    --patch <file>       apply an IPS/UPS/BPS patch (default: <rom>.bps/.ups/.ips if present)
    --resume             continue where the last session ended (if it can)
    --bios <file>        use a real BIOS (default: built-in HLE replacement)
    --skip-intro         with a real BIOS: skip the logo animation
    --scale <1-8>        initial window scale (default 4)
    --no-audio           disable sound
    --cheats <file>      GameShark/Action Replay codes (default: <rom>.cht if present)
    --headless <frames>  run N frames without a window, then exit
    --screenshot <file>  (with --headless) save the last frame as PNG
    --wav <file>         (with --headless) record the audio to a WAV file
    --keys <script>      scripted key presses, e.g. 120+10=start,200+5=a+b
                         (Start from frame 120 for 10 frames; also works in the window)
    --ui-shot <file>     screenshot of the whole window (after --ui-frames UI frames), then exit
    --ui-frames <n>      (with --ui-shot) UI frames to wait before the screenshot (default 90)
    --hide-layers <l>    hide PPU layers (diagnostics): 0,1,2,3,obj – e.g. 0,obj
    --turbo <n>          start with turbo x<n> enabled (0 = uncapped)
    --record <file.avi>  start recording gameplay to a file immediately (in the window: F8)
    --fullscreen         start fullscreen
    --mic                arm the microphone immediately (muted by default; in the window: F7)
    --open <windows>     open tool windows: settings,cpu,palette,tiles,help,about,link,cheats
    --link-host <port>   start hosting a link-cable game right away (e.g. 5555)
    --link-join <addr>   join a link-cable host right away (host[:port])
    --lang <code>        interface language: en, zh, es, fr, it, pt, de, nl, sv, pl, ja, ko, ru, tr
                         (default: en, or the one chosen in View -> Language)
    --help               this help

CONTROLS: arrows, X = A, Z = B, A = L, S = R, Enter = Start, Backspace = Select.
Full list of shortcuts: Help menu -> Controls.
";

struct Options {
    rom: Option<PathBuf>,
    patch: Option<PathBuf>,
    resume: bool,
    bios: Option<PathBuf>,
    skip_intro: bool,
    scale: u32,
    audio: bool,
    cheats: Option<PathBuf>,
    headless: Option<u32>,
    screenshot: Option<PathBuf>,
    wav: Option<PathBuf>,
    keys: Vec<script::Step>,
    ui_shot: Option<PathBuf>,
    ui_frames: u32,
    open: Vec<String>,
    link_host: Option<u16>,
    link_join: Option<String>,
    layers: u16,
    turbo: Option<u32>,
    record: Option<PathBuf>,
    fullscreen: bool,
    mic: bool,
    lang: Option<i18n::Lang>,
}

fn parse_args() -> Result<Options, String> {
    let mut args = std::env::args().skip(1);
    let mut opts = Options {
        rom: None,
        patch: None,
        resume: false,
        bios: None,
        skip_intro: false,
        scale: 4,
        audio: true,
        cheats: None,
        headless: None,
        screenshot: None,
        wav: None,
        keys: Vec::new(),
        ui_shot: None,
        ui_frames: 90,
        open: Vec::new(),
        link_host: None,
        link_join: None,
        layers: 0x1F00,
        turbo: None,
        record: None,
        fullscreen: false,
        mic: false,
        lang: None,
    };
    while let Some(a) = args.next() {
        let mut value = |name: &str| args.next().ok_or_else(|| format!("{name} needs a value"));
        match a.as_str() {
            "--help" | "-h" => {
                print!("{HELP}");
                std::process::exit(0);
            }
            "--patch" => opts.patch = Some(value("--patch")?.into()),
            "--resume" => opts.resume = true,
            "--bios" => opts.bios = Some(value("--bios")?.into()),
            "--skip-intro" => opts.skip_intro = true,
            "--scale" => opts.scale = value("--scale")?.parse().map_err(|_| "invalid scale")?,
            "--no-audio" => opts.audio = false,
            "--cheats" => opts.cheats = Some(value("--cheats")?.into()),
            "--headless" => {
                opts.headless = Some(
                    value("--headless")?
                        .parse()
                        .map_err(|_| "invalid frame count")?,
                )
            }
            "--screenshot" => opts.screenshot = Some(value("--screenshot")?.into()),
            "--wav" => opts.wav = Some(value("--wav")?.into()),
            "--keys" => opts.keys = script::parse(&value("--keys")?)?,
            "--ui-shot" => opts.ui_shot = Some(value("--ui-shot")?.into()),
            "--ui-frames" => {
                opts.ui_frames = value("--ui-frames")?
                    .parse()
                    .map_err(|_| "invalid frame count")?
            }
            "--hide-layers" => {
                for l in value("--hide-layers")?.split(',') {
                    let bit = match l.trim() {
                        "0" | "1" | "2" | "3" => 8 + l.trim().parse::<u16>().unwrap_or(0),
                        "obj" => 12,
                        other => return Err(format!("unknown layer: {other} (0-3 or obj)")),
                    };
                    opts.layers &= !(1 << bit);
                }
            }
            "--record" => opts.record = Some(PathBuf::from(value("--record")?)),
            "--fullscreen" => opts.fullscreen = true,
            "--mic" => opts.mic = true,
            "--lang" => {
                let code = value("--lang")?;
                opts.lang = Some(i18n::Lang::from_code(&code).ok_or_else(|| {
                    let all: Vec<&str> = i18n::Lang::ALL.iter().map(|l| l.code()).collect();
                    format!("unknown language \"{code}\" (try: {})", all.join(", "))
                })?);
            }
            "--turbo" => {
                opts.turbo = Some(
                    value("--turbo")?
                        .parse()
                        .map_err(|_| "invalid turbo multiplier")?,
                )
            }
            "--link-host" => {
                opts.link_host = Some(
                    value("--link-host")?
                        .parse()
                        .map_err(|_| "invalid link port")?,
                );
            }
            "--link-join" => opts.link_join = Some(value("--link-join")?),
            "--open" => opts.open = value("--open")?.split(',').map(str::to_owned).collect(),
            s if s.starts_with('-') => return Err(format!("unknown option: {s}")),
            _ => opts.rom = Some(PathBuf::from(a)),
        }
    }
    Ok(opts)
}

fn main() {
    let opts = match parse_args() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("error: {e}\n\n{HELP}");
            std::process::exit(2);
        }
    };
    if let Some(frames) = opts.headless {
        let Some(path) = opts.rom.clone() else {
            eprintln!("error: --headless needs a ROM file\n\n{HELP}");
            std::process::exit(2);
        };
        if let Err(e) = run_headless(&path, frames, &opts) {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
        return;
    }
    if console::relaunch_without_console() {
        return;
    }
    report_crashes();
    if let Err(e) = run_gui(opts) {
        eprintln!("error: {e}");
        show_error(&e);
        std::process::exit(1);
    }
}

/// After a double click there is no terminal, so a crash would be silent: we write it to `crash.log` next to
/// the settings and show a message box.
fn report_crashes() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        previous(info);
        let dir = config::Config::dir();
        let path = dir.join("crash.log");
        let text = format!("Kvarz {}\n{info}\n", env!("CARGO_PKG_VERSION"));
        let saved = std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&path, &text));
        let note = match saved {
            Ok(()) => format!("\n\nDetails were saved to {}", path.display()),
            Err(_) => String::new(),
        };
        show_error(&format!("Kvarz crashed.\n\n{info}{note}"));
    }));
}

fn show_error(message: &str) {
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title("Kvarz")
        .set_description(message)
        .show();
}

fn run_gui(opts: Options) -> Result<(), String> {
    let size = egui_size(opts.scale);
    let viewport = eframe::egui::ViewportBuilder::default()
        .with_title("Kvarz")
        .with_inner_size(size)
        .with_min_inner_size([520.0, 420.0])
        .with_icon(eframe::egui::IconData {
            // 64×64 RGBA generated from the logo by tools/make_icon.py
            rgba: include_bytes!("../assets/icon-64.rgba").to_vec(),
            width: 64,
            height: 64,
        })
        .with_drag_and_drop(true);
    let native = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    let launch = app::Launch {
        rom: opts.rom,
        patch: opts.patch,
        resume: opts.resume,
        bios: opts.bios,
        skip_intro: opts.skip_intro.then_some(true),
        audio: opts.audio,
        cheats: opts.cheats,
        script: opts.keys,
        ui_shot: opts.ui_shot.map(|p| (p, opts.ui_frames)),
        windows: opts.open,
        link_host: opts.link_host,
        link_join: opts.link_join,
        layers: opts.layers,
        turbo: opts.turbo,
        record: opts.record,
        fullscreen: opts.fullscreen,
        mic: opts.mic,
        lang: opts.lang,
    };
    eframe::run_native(
        "Kvarz",
        native,
        Box::new(move |cc| Ok(Box::new(app::App::new(cc, launch)))),
    )
    .map_err(|e| format!("can't open the window: {e}"))
}

/// Window size for a given scale of the game screen: picture + side panel + menu and status bar.
fn egui_size(scale: u32) -> [f32; 2] {
    let n = scale.clamp(1, 8) as f32;
    [WIDTH as f32 * n + 320.0, HEIGHT as f32 * n + 110.0]
}

fn run_headless(rom_path: &Path, frames: u32, opts: &Options) -> Result<(), String> {
    let game = patch::load_game(rom_path, opts.patch.as_deref())?;
    if let Some(p) = &game.patch {
        eprintln!("patch applied: {}", p.display());
    }
    let bios = match &opts.bios {
        Some(p) => Some(rom::load_bios(p).map_err(|e| format!("{}: {e}", p.display()))?),
        None => None,
    };
    let cheat_file = opts
        .cheats
        .clone()
        .unwrap_or_else(|| rom_path.with_extension("cht"));
    let cheats = match std::fs::read_to_string(&cheat_file) {
        Ok(text) => cheats::parse(&text).map_err(|e| format!("{}: {e}", cheat_file.display()))?,
        Err(e) if opts.cheats.is_some() => return Err(format!("{}: {e}", cheat_file.display())),
        Err(_) => Vec::new(),
    };
    let machine = emu::Machine {
        rom: game.rom,
        bios,
        skip_intro: opts.skip_intro,
        save_path: game.save_base.with_extension("sav"),
        rom_path: game.save_base,
        cheats,
        script: opts.keys.clone(),
        layers: opts.layers,
    };
    let mut gba = machine.build(false);
    let mut audio = Vec::new();
    for frame in 0..frames {
        gba.set_keys(script::keys_at(&machine.script, frame));
        gba.run_frame();
        gba.drain_audio(&mut audio);
        if opts.wav.is_none() {
            audio.clear(); // without recording we do not keep samples in memory
        }
    }
    if let Some(path) = &opts.wav {
        let (n, peak, rms) = wav::stats(&audio);
        std::fs::write(path, wav::encode(&audio, gba_core::apu::SAMPLE_RATE))
            .map_err(|e| format!("{}: {e}", path.display()))?;
        eprintln!(
            "audio saved: {} ({n} frames, peak {peak:.3}, RMS {rms:.4})",
            path.display()
        );
    }
    if let Some(path) = &opts.screenshot {
        write_screenshot(&gba, path)?;
        eprintln!("screenshot saved: {}", path.display());
    }
    if let Some(save) = gba.take_save_if_dirty() {
        std::fs::write(&machine.save_path, save).map_err(|e| e.to_string())?;
    }
    eprintln!(
        "R12 = {:#x}, PC = {:#010x}",
        gba.cpu.regs.get(12),
        gba.cpu.regs.pc()
    );
    Ok(())
}

fn write_screenshot(gba: &Gba, path: &Path) -> Result<(), String> {
    let data = png::encode(gba.framebuffer(), WIDTH, HEIGHT, 2);
    std::fs::write(path, data).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_size_grows_with_scale_and_is_clamped() {
        assert!(egui_size(2)[0] < egui_size(4)[0]);
        assert_eq!(egui_size(0), egui_size(1));
        assert_eq!(egui_size(100), egui_size(8));
    }
}
