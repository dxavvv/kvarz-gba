//! Diagnostic tool: runs a ROM and prints the last instructions once PC leaves the ROM.
//! Usage: `cargo run --release -p gba-core --example trace -- rom.gba [max_instructions]`

use std::collections::VecDeque;

use gba_core::Gba;

fn main() {
    let mut args = std::env::args().skip(1);
    let rom = std::fs::read(args.next().expect("usage: give the path of a ROM"))
        .expect("could not read the ROM");
    let limit: u64 = args
        .next()
        .map(|s| s.parse().unwrap())
        .unwrap_or(50_000_000);
    let mut gba = Gba::new(rom, None, true);
    let mut history: VecDeque<(u32, u32, bool, u32)> = VecDeque::new();
    for n in 0..limit {
        let pc = gba.cpu.next_instruction_addr();
        let sp = gba.cpu.regs.sp();
        let valid =
            (matches!(pc >> 24, 2 | 3 | 8 | 9) || pc < 0x4000) && matches!(sp >> 24, 0 | 2 | 3);
        if !valid {
            println!("PC left the ROM after {n} instructions: {pc:#010x}");
            for (pc, op, thumb, cpsr) in &history {
                println!(
                    "{pc:#010x}: {op:08x} {} cpsr={cpsr:08x}",
                    if *thumb { "T" } else { "A" }
                );
            }
            for r in 0..16 {
                print!("r{r}={:08x} ", gba.cpu.regs.get(r));
            }
            println!();
            return;
        }
        let thumb = gba.cpu.regs.thumb();
        let op = if thumb {
            gba.peek32(pc) & 0xFFFF
        } else {
            gba.peek32(pc)
        };
        if history.len() == 24 {
            history.pop_front();
        }
        history.push_back((pc, op, thumb, gba.cpu.regs.cpsr().bits()));
        gba.step();
    }
    println!(
        "instruction limit reached, PC = {:#010x}, R12 = {}",
        gba.cpu.next_instruction_addr(),
        gba.cpu.regs.get(12)
    );
}
