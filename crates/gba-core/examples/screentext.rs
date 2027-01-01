//! Prints the text of the libgba console from the BG0 tile map, to read automatically the results
//! of test ROMs (e.g. nba-emu/hw-test) that print "PASS"/"FAIL" on the screen.
//! Usage: `cargo run --release -p gba-core --example screentext -- rom.gba [frames] [BUTTON@frame ...]`
//! e.g. `... rom.gba 400 A@100 DOWN@150 A@200` (a button is held for 3 frames).

use gba_core::Gba;
use gba_core::gba::key;

fn main() {
    let mut args = std::env::args().skip(1);
    let rom = std::fs::read(args.next().expect("usage: give the path of a ROM"))
        .expect("could not read the ROM");
    let frames: usize = args.next().map(|s| s.parse().unwrap()).unwrap_or(300);
    let presses: Vec<(u16, usize)> = args
        .filter_map(|a| {
            let (name, at) = a.split_once('@')?;
            let bit = match name.to_ascii_uppercase().as_str() {
                "A" => key::A,
                "B" => key::B,
                "SELECT" => key::SELECT,
                "START" => key::START,
                "RIGHT" => key::RIGHT,
                "LEFT" => key::LEFT,
                "UP" => key::UP,
                "DOWN" => key::DOWN,
                "R" => key::R,
                "L" => key::L,
                _ => return None,
            };
            Some((bit, at.parse().ok()?))
        })
        .collect();
    let mut gba = Gba::new(rom, None, true);
    if std::env::var_os("KVARZ_SCROLLBACK").is_some() {
        // The console scrolls, so older lines disappear. We sample the screen every few hundred
        // instructions and collect all lines in the order in which they first appear.
        let mut seen: Vec<String> = Vec::new();
        for n in 0..(frames as u64 * 90_000) {
            gba.step();
            if n % 150 == 0 {
                for line in read_lines(&mut gba) {
                    if !seen.contains(&line) {
                        seen.push(line);
                    }
                }
            }
        }
        // Skip lines that are only the beginning of another one (screen sampled while it was printing).
        let complete: Vec<&String> = seen
            .iter()
            .filter(|l| {
                !seen
                    .iter()
                    .any(|o| o.len() > l.len() && o.starts_with(l.as_str()))
            })
            .collect();
        complete.iter().for_each(|l| println!("{l}"));
        return;
    }
    for f in 0..frames {
        let held = presses
            .iter()
            .filter(|(_, at)| (*at..*at + 3).contains(&f))
            .fold(0, |m, (b, _)| m | b);
        gba.set_keys(held);
        gba.run_frame();
    }
    read_lines(&mut gba).iter().for_each(|l| println!("{l}"));
}

fn read_lines(gba: &mut Gba) -> Vec<String> {
    let cnt = gba.peek32(0x0400_0008) & 0xFFFF;
    let mut lines = Vec::new();
    let map = 0x0600_0000 + ((cnt >> 8) & 31) * 0x800;
    for row in 0..20 {
        let line: String = (0..30)
            .map(|col| {
                let addr = map + (row * 32 + col) * 2;
                let entry = (gba.peek32(addr & !3) >> ((addr & 2) * 8)) & 0x3FF;
                // libgba: tile number = ASCII code of the character (empty cell = 0).
                char::from_u32(entry)
                    .filter(|c| (' '..='~').contains(c))
                    .unwrap_or(' ')
            })
            .collect();
        let line = line.trim_end().to_string();
        if !line.is_empty() {
            lines.push(line);
        }
    }
    lines
}
