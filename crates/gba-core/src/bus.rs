//! The bus abstraction through which the CPU (and later DMA) sees memory.

/// 32-bit address bus, little-endian.
///
/// # Contract
///
/// * The methods `read16/32` and `write16/32` receive the address **exactly as the CPU
///   put it out**. The implementation itself must ignore the low bits (alignment to 2/4
///   bytes), as hardware does.
/// * The **rotation** of unaligned reads (`LDR` with an address not aligned to 4,
///   `LDRH` not aligned to 2) is done by the CPU, not by the bus: it is a behaviour
///   of the ARM7TDMI core, not of memory (GBATEK, "ARM CPU Memory Alignments").
/// * Reads take `&mut self`, because I/O registers and open bus can have side
///   effects (e.g. updating the "last value read").
///
/// # Timing
///
/// The bus counts access cycles itself (wait states, and Seq/NonSeq
/// detected from the continuity of addresses); the CPU only adds internal cycles through
/// [`Bus::idle`].
pub trait Bus {
    fn read8(&mut self, addr: u32) -> u8;
    fn read16(&mut self, addr: u32) -> u16;
    fn read32(&mut self, addr: u32) -> u32;

    fn write8(&mut self, addr: u32, value: u8);
    fn write16(&mut self, addr: u32, value: u16);
    fn write32(&mut self, addr: u32, value: u32);

    /// Opcode fetch by the CPU (pipeline). An ordinary read by default; the system bus tells them
    /// apart to emulate the read protection of the BIOS (which only BIOS code may read).
    fn fetch16(&mut self, addr: u32) -> u16 {
        self.read16(addr)
    }

    fn fetch32(&mut self, addr: u32) -> u32 {
        self.read32(addr)
    }

    /// The HLE BIOS sets the value returned when the BIOS is read from outside (see `SysBus`).
    fn set_bios_latch(&mut self, _value: u32) {}

    /// Internal CPU cycles (I-cycles: multiplication, shift by register, the "load"
    /// phase) that are not bus accesses. Ignored by default.
    fn idle(&mut self, _cycles: u32) {}

    /// Cycles of BIOS work after an HLE function ends (return from SWI). If the function put the CPU to
    /// sleep, the cost is charged only after it wakes up, as on hardware.
    fn bios_exit_cost(&mut self, cycles: u32) {
        self.idle(cycles);
    }

    /// Whether the IRQ line is active (IME && IE & IF != 0). The CPU checks it
    /// before every instruction and takes the interrupt if the I flag in CPSR is clear.
    fn irq_pending(&self) -> bool {
        false
    }
}

/// Flat RAM without a memory map, for CPU tests and simple harnesses.
///
/// The address wraps modulo the size, so every address is valid.
/// The size must be a power of two and ≥ 4.
#[derive(Clone, Debug)]
pub struct FlatBus {
    mem: Vec<u8>,
    mask: usize,
}

impl FlatBus {
    pub fn new(size: usize) -> Self {
        assert!(
            size.is_power_of_two() && size >= 4,
            "the size of FlatBus must be a power of two >= 4"
        );
        Self {
            mem: vec![0; size],
            mask: size - 1,
        }
    }

    /// Copies `data` starting at address `addr` (handy for loading test programs).
    pub fn load(&mut self, addr: u32, data: &[u8]) {
        for (i, &b) in data.iter().enumerate() {
            self.write8(addr.wrapping_add(i as u32), b);
        }
    }

    fn idx(&self, addr: u32) -> usize {
        addr as usize & self.mask
    }
}

impl Bus for FlatBus {
    fn read8(&mut self, addr: u32) -> u8 {
        self.mem[self.idx(addr)]
    }

    fn read16(&mut self, addr: u32) -> u16 {
        let i = self.idx(addr & !1);
        u16::from_le_bytes([self.mem[i], self.mem[i + 1]])
    }

    fn read32(&mut self, addr: u32) -> u32 {
        let i = self.idx(addr & !3);
        u32::from_le_bytes([
            self.mem[i],
            self.mem[i + 1],
            self.mem[i + 2],
            self.mem[i + 3],
        ])
    }

    fn write8(&mut self, addr: u32, value: u8) {
        let i = self.idx(addr);
        self.mem[i] = value;
    }

    fn write16(&mut self, addr: u32, value: u16) {
        let i = self.idx(addr & !1);
        self.mem[i..i + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn write32(&mut self, addr: u32, value: u32) {
        let i = self.idx(addr & !3);
        self.mem[i..i + 4].copy_from_slice(&value.to_le_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn little_endian_roundtrip() {
        let mut bus = FlatBus::new(64);
        bus.write32(0, 0x1122_3344);
        assert_eq!(bus.read8(0), 0x44);
        assert_eq!(bus.read8(3), 0x11);
        assert_eq!(bus.read16(0), 0x3344);
        assert_eq!(bus.read16(2), 0x1122);
        assert_eq!(bus.read32(0), 0x1122_3344);
    }

    #[test]
    fn unaligned_accesses_are_force_aligned() {
        let mut bus = FlatBus::new(64);
        bus.write32(4, 0xAABB_CCDD);
        // The bus does NOT rotate, it only aligns (rotation is the CPU's job).
        assert_eq!(bus.read32(5), 0xAABB_CCDD);
        assert_eq!(bus.read32(7), 0xAABB_CCDD);
        assert_eq!(bus.read16(5), 0xCCDD);
        bus.write16(9, 0x1234); // -> address 8
        assert_eq!(bus.read16(8), 0x1234);
    }

    #[test]
    fn address_wraps_around() {
        let mut bus = FlatBus::new(16);
        bus.write8(16 + 3, 0x7F);
        assert_eq!(bus.read8(3), 0x7F);
    }

    #[test]
    fn load_copies_bytes() {
        let mut bus = FlatBus::new(16);
        bus.load(4, &[1, 2, 3, 4]);
        assert_eq!(bus.read32(4), 0x0403_0201);
    }

    #[test]
    #[should_panic]
    fn rejects_non_power_of_two() {
        let _ = FlatBus::new(12);
    }
}
