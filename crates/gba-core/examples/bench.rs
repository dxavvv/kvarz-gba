//! Measures emulation speed: `bench rom.gba [frames]` prints frames per second and the cost of a CPU step.
use std::time::Instant;

use gba_core::Gba;
use gba_core::gba::key;

fn main() {
    let mut a = std::env::args().skip(1);
    let rom = std::fs::read(a.next().expect("usage: give the path of a ROM"))
        .expect("could not read the file");
    let n: u32 = a.next().map(|s| s.parse().unwrap()).unwrap_or(1500);
    let mut g = Gba::new(rom, None, true);
    let mut audio = Vec::new();
    let mut steps = 0u64;
    let t = Instant::now();
    for f in 0..n {
        let k = if f >= 1100 && f % 50 < 4 {
            key::A
        } else if f >= 1100 && f % 50 >= 25 && f % 50 < 29 {
            key::START
        } else {
            0
        };
        g.set_keys(k);
        g.bus.frame_ready = false;
        while !g.bus.frame_ready {
            g.step();
            steps += 1;
        }
        audio.clear();
        g.drain_audio(&mut audio);
    }
    let s = t.elapsed().as_secs_f64();
    println!(
        "CPU steps: {steps} ({:.0} ns/step, {:.1} steps/frame)",
        s * 1e9 / steps as f64,
        steps as f64 / n as f64
    );
    println!(
        "{n} frames in {s:.2} s = {:.0} fps ({:.1}x real time)",
        n as f64 / s,
        n as f64 / s / 59.7275
    );
}
