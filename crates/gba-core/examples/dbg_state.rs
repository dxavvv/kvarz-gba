//! Shows the state after N frames: PC, CPSR, IE/IF/IME, sleep. `dbg_state rom.gba [frames]`
use gba_core::Gba;
fn main() {
    let mut a = std::env::args().skip(1);
    let rom = std::fs::read(a.next().unwrap()).unwrap();
    let n: usize = a.next().map(|s| s.parse().unwrap()).unwrap_or(60);
    let mut g = Gba::new(rom, None, true);
    for _ in 0..n {
        g.run_frame();
    }
    let ie = g.peek32(0x0400_0200);
    let ime = g.peek32(0x0400_0208) & 1;
    println!(
        "PC={:#010x} cpsr={:#010x} halted={} IE|IF<<16={:#010x} IME={}",
        g.cpu.next_instruction_addr(),
        g.cpu.regs.cpsr().bits(),
        g.bus.halted,
        ie,
        ime
    );
    for r in 0..16 {
        print!("r{r}={:08x} ", g.cpu.regs.get(r));
    }
    println!();
}
