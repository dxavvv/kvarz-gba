//! Abstrakcja magistrali, przez którą CPU (i później DMA) widzi pamięć.

/// Magistrala adresowa 32-bit, little-endian.
///
/// # Kontrakt
///
/// * Metody `read16/32` i `write16/32` dostają adres **tak, jak wystawił go
///   CPU**. Implementacja musi sama zignorować młodsze bity (wyrównanie do 2/4
///   bajtów) – tak działa sprzęt.
/// * **Rotację** niewyrównanych odczytów (`LDR` z adresem niewyrównanym do 4,
///   `LDRH` niewyrównany do 2) wykonuje CPU, nie magistrala – to zachowanie
///   rdzenia ARM7TDMI, a nie pamięci (GBATEK, „ARM CPU Memory Alignments").
/// * Odczyty biorą `&mut self`, bo rejestry I/O i open-bus mogą mieć skutki
///   uboczne (np. aktualizacja „ostatnio odczytanej wartości").
///
/// # Taktowanie
///
/// Magistrala sama liczy cykle dostępów (wait-states, rozróżnienie Seq/NonSeq
/// wykrywane po ciągłości adresów); CPU dokłada tylko cykle wewnętrzne przez
/// [`Bus::idle`].
pub trait Bus {
    fn read8(&mut self, addr: u32) -> u8;
    fn read16(&mut self, addr: u32) -> u16;
    fn read32(&mut self, addr: u32) -> u32;

    fn write8(&mut self, addr: u32, value: u8);
    fn write16(&mut self, addr: u32, value: u16);
    fn write32(&mut self, addr: u32, value: u32);

    /// Pobranie opcodu przez CPU (potok). Domyślnie zwykły odczyt; magistrala systemowa
    /// rozróżnia je, żeby emulować ochronę odczytu BIOS-u (czytać go wolno tylko z kodu BIOS-u).
    fn fetch16(&mut self, addr: u32) -> u16 {
        self.read16(addr)
    }

    fn fetch32(&mut self, addr: u32) -> u32 {
        self.read32(addr)
    }

    /// HLE BIOS ustawia wartość, którą zwróci odczyt BIOS-u spoza BIOS-u (patrz `SysBus`).
    fn set_bios_latch(&mut self, _value: u32) {}

    /// Cykle wewnętrzne CPU (I-cycles: mnożenia, shift rejestrem, faza
    /// „load"), które nie są dostępem do magistrali. Domyślnie ignorowane.
    fn idle(&mut self, _cycles: u32) {}

    /// Cykle pracy BIOS-u po zakończeniu funkcji HLE (powrót z SWI). Jeśli funkcja uśpiła CPU,
    /// koszt zostaje naliczony dopiero po jego obudzeniu – tak jak na sprzęcie.
    fn bios_exit_cost(&mut self, cycles: u32) {
        self.idle(cycles);
    }

    /// Czy linia IRQ jest aktywna (IME && IE & IF != 0). CPU sprawdza to
    /// przed każdą instrukcją i bierze przerwanie, jeśli flaga I w CPSR jest wyczyszczona.
    fn irq_pending(&self) -> bool {
        false
    }
}

/// Płaska pamięć RAM bez map pamięci – do testów CPU i prostych harnessów.
///
/// Adres jest zawijany modulo rozmiar, więc każdy adres jest ważny.
/// Rozmiar musi być potęgą dwójki i ≥ 4.
#[derive(Clone, Debug)]
pub struct FlatBus {
    mem: Vec<u8>,
    mask: usize,
}

impl FlatBus {
    pub fn new(size: usize) -> Self {
        assert!(
            size.is_power_of_two() && size >= 4,
            "rozmiar FlatBus musi być potęgą dwójki >= 4"
        );
        Self {
            mem: vec![0; size],
            mask: size - 1,
        }
    }

    /// Kopiuje `data` od adresu `addr` (przydatne do wgrywania programów testowych).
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
        // Magistrala NIE rotuje – tylko wyrównuje (rotacja to sprawa CPU).
        assert_eq!(bus.read32(5), 0xAABB_CCDD);
        assert_eq!(bus.read32(7), 0xAABB_CCDD);
        assert_eq!(bus.read16(5), 0xCCDD);
        bus.write16(9, 0x1234); // -> adres 8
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
