//! Execution of 16-bit instructions (Thumb state).
//!
//! In Thumb state R15 = A + 4, so reading PC in an instruction gives
//! the correct value without corrections.

use super::{Cpu, LR, PC, SP, alu, mulflags};
use crate::bus::Bus;

impl Cpu {
    pub(super) fn exec_thumb<B: Bus>(&mut self, bus: &mut B, op: u16) {
        let op = op as u32;
        match op >> 13 {
            0b000 => {
                if (op >> 11) & 3 == 3 {
                    self.thumb_add_sub(op);
                } else {
                    self.thumb_shift_imm(op);
                }
            }
            0b001 => self.thumb_imm8(op),
            0b010 => match (op >> 10) & 7 {
                0 => self.thumb_alu(bus, op),
                1 => self.thumb_hi_reg(bus, op),
                2 | 3 => {
                    // LDR Rd, [PC, #imm8*4]
                    let rd = ((op >> 8) & 7) as usize;
                    let addr = (self.regs.pc() & !3).wrapping_add((op & 0xFF) << 2);
                    let v = Self::load32(bus, addr);
                    bus.idle(1);
                    self.regs.set(rd, v);
                }
                _ => self.thumb_load_store_reg(bus, op),
            },
            0b011 => self.thumb_load_store_imm(bus, op),
            0b100 => {
                if op & (1 << 12) == 0 {
                    self.thumb_load_store_half(bus, op);
                } else {
                    self.thumb_load_store_sp(bus, op);
                }
            }
            0b101 => {
                if op & (1 << 12) == 0 {
                    // ADD Rd, PC/SP, #imm8*4
                    let rd = ((op >> 8) & 7) as usize;
                    let base = if op & (1 << 11) != 0 {
                        self.regs.sp()
                    } else {
                        self.regs.pc() & !3
                    };
                    self.regs.set(rd, base.wrapping_add((op & 0xFF) << 2));
                } else if op & 0x0F00 == 0 {
                    // ADD/SUB SP, #imm7*4
                    let off = (op & 0x7F) << 2;
                    let sp = self.regs.sp();
                    self.regs.set(
                        SP,
                        if op & 0x80 != 0 {
                            sp.wrapping_sub(off)
                        } else {
                            sp.wrapping_add(off)
                        },
                    );
                } else if op & 0x0600 == 0x0400 {
                    self.thumb_push_pop(bus, op);
                } else {
                    self.enter_undefined(bus);
                }
            }
            0b110 => {
                if op & (1 << 12) == 0 {
                    self.thumb_block_transfer(bus, op);
                } else {
                    let cond = (op >> 8) & 0xF;
                    match cond {
                        0xF => self.software_interrupt(bus, (op & 0xFF) as u8),
                        0xE => self.enter_undefined(bus),
                        _ => {
                            if self.check_cond(cond) {
                                let off = ((op & 0xFF) as u8 as i8 as i32 as u32) << 1;
                                let target = self.regs.pc().wrapping_add(off);
                                self.write_pc(bus, target);
                            }
                        }
                    }
                }
            }
            _ => self.thumb_branch(bus, op),
        }
    }

    /// NZ (+C) flags after a logical operation or a shift.
    fn thumb_set_nzc(&mut self, value: u32, carry: bool) {
        let mut p = self.regs.cpsr();
        p.set_n(value >> 31 != 0);
        p.set_z(value == 0);
        p.set_c(carry);
        self.regs.set_cpsr_flags(p);
    }

    fn set_nzcv(&mut self, (value, c, v): (u32, bool, bool)) -> u32 {
        let mut p = self.regs.cpsr();
        p.set_n(value >> 31 != 0);
        p.set_z(value == 0);
        p.set_c(c);
        p.set_v(v);
        self.regs.set_cpsr_flags(p);
        value
    }

    fn thumb_shift_imm(&mut self, op: u32) {
        let kind = (op >> 11) & 3;
        let amount = (op >> 6) & 0x1F;
        let rs = ((op >> 3) & 7) as usize;
        let rd = (op & 7) as usize;
        let carry = self.regs.cpsr().c();
        let (v, c) = alu::shift_imm(kind, self.regs.get(rs), amount, carry);
        self.regs.set(rd, v);
        self.thumb_set_nzc(v, c);
    }

    fn thumb_add_sub(&mut self, op: u32) {
        let rs = ((op >> 3) & 7) as usize;
        let rd = (op & 7) as usize;
        let field = (op >> 6) & 7;
        let operand = if op & (1 << 10) != 0 {
            field
        } else {
            self.regs.get(field as usize)
        };
        let a = self.regs.get(rs);
        let res = if op & (1 << 9) != 0 {
            alu::sub_with_flags(a, operand)
        } else {
            alu::add_with_carry(a, operand, false)
        };
        let v = self.set_nzcv(res);
        self.regs.set(rd, v);
    }

    fn thumb_imm8(&mut self, op: u32) {
        let rd = ((op >> 8) & 7) as usize;
        let imm = op & 0xFF;
        let a = self.regs.get(rd);
        match (op >> 11) & 3 {
            0 => {
                let c = self.regs.cpsr().c();
                self.regs.set(rd, imm);
                self.thumb_set_nzc(imm, c);
            }
            1 => {
                self.set_nzcv(alu::sub_with_flags(a, imm));
            }
            2 => {
                let v = self.set_nzcv(alu::add_with_carry(a, imm, false));
                self.regs.set(rd, v);
            }
            _ => {
                let v = self.set_nzcv(alu::sub_with_flags(a, imm));
                self.regs.set(rd, v);
            }
        }
    }

    fn thumb_alu<B: Bus>(&mut self, bus: &mut B, op: u32) {
        let rs = ((op >> 3) & 7) as usize;
        let rd = (op & 7) as usize;
        let a = self.regs.get(rd);
        let b = self.regs.get(rs);
        let carry = self.regs.cpsr().c();

        match (op >> 6) & 0xF {
            0x0 => self.thumb_logic(rd, a & b),
            0x1 => self.thumb_logic(rd, a ^ b),
            0x2 | 0x3 | 0x4 | 0x7 => {
                bus.idle(1);
                let (v, c) = match (op >> 6) & 0xF {
                    0x2 => alu::shift_reg(0, a, b, carry),
                    0x3 => alu::shift_reg(1, a, b, carry),
                    0x4 => alu::shift_reg(2, a, b, carry),
                    _ => alu::shift_reg(3, a, b, carry),
                };
                self.regs.set(rd, v);
                self.thumb_set_nzc(v, c);
            }
            0x5 => {
                let v = self.set_nzcv(alu::add_with_carry(a, b, carry));
                self.regs.set(rd, v);
            }
            0x6 => {
                let v = self.set_nzcv(alu::sbc_with_flags(a, b, carry));
                self.regs.set(rd, v);
            }
            0x8 => {
                let v = a & b;
                self.thumb_set_nzc(v, carry);
            }
            0x9 => {
                let v = self.set_nzcv(alu::sub_with_flags(0, b));
                self.regs.set(rd, v);
            }
            0xA => {
                self.set_nzcv(alu::sub_with_flags(a, b));
            }
            0xB => {
                self.set_nzcv(alu::add_with_carry(a, b, false));
            }
            0xC => self.thumb_logic(rd, a | b),
            0xD => {
                // MUL: the multiplier is Rd (`a`).
                let v = a.wrapping_mul(b);
                let cycles = Self::mul_cycles(a, true);
                bus.idle(cycles);
                self.regs.set(rd, v);
                let carry = if cycles == 4 {
                    mulflags::carry_full(a)
                } else {
                    mulflags::carry_early(b, a, 0)
                };
                self.thumb_set_nzc(v, carry);
            }
            0xE => self.thumb_logic(rd, a & !b),
            _ => self.thumb_logic(rd, !b),
        }
    }

    /// Thumb logical operation: write the result + NZ, C unchanged.
    fn thumb_logic(&mut self, rd: usize, v: u32) {
        let c = self.regs.cpsr().c();
        self.regs.set(rd, v);
        self.thumb_set_nzc(v, c);
    }

    fn thumb_hi_reg<B: Bus>(&mut self, bus: &mut B, op: u32) {
        let rd = ((op & 7) | ((op >> 4) & 8)) as usize;
        let rs = ((op >> 3) & 0xF) as usize;
        let src = self.regs.get(rs);
        match (op >> 8) & 3 {
            0 => {
                let v = self.regs.get(rd).wrapping_add(src);
                if rd == PC {
                    self.write_pc(bus, v & !1);
                } else {
                    self.regs.set(rd, v);
                }
            }
            1 => {
                self.set_nzcv(alu::sub_with_flags(self.regs.get(rd), src));
            }
            2 => {
                if rd == PC {
                    self.write_pc(bus, src & !1);
                } else {
                    self.regs.set(rd, src);
                }
            }
            _ => {
                // BX Rs: bit 0 selects the state
                self.regs.set_thumb(src & 1 != 0);
                self.write_pc(bus, src);
            }
        }
    }

    fn thumb_load_store_reg<B: Bus>(&mut self, bus: &mut B, op: u32) {
        let rd = (op & 7) as usize;
        let addr = self
            .regs
            .get(((op >> 3) & 7) as usize)
            .wrapping_add(self.regs.get(((op >> 6) & 7) as usize));

        if op & (1 << 9) == 0 {
            // STR/STRB/LDR/LDRB
            let load = op & (1 << 11) != 0;
            let byte = op & (1 << 10) != 0;
            self.thumb_transfer(bus, rd, addr, load, byte);
        } else {
            // STRH / LDSB / LDRH / LDSH
            match (op >> 10) & 3 {
                0 => bus.write16(addr, self.regs.get(rd) as u16),
                1 => {
                    let v = bus.read8(addr) as i8 as i32 as u32;
                    bus.idle(1);
                    self.regs.set(rd, v);
                }
                2 => {
                    let v = Self::load16(bus, addr);
                    bus.idle(1);
                    self.regs.set(rd, v);
                }
                _ => {
                    let v = Self::load16_signed(bus, addr);
                    bus.idle(1);
                    self.regs.set(rd, v);
                }
            }
        }
    }

    fn thumb_transfer<B: Bus>(
        &mut self,
        bus: &mut B,
        rd: usize,
        addr: u32,
        load: bool,
        byte: bool,
    ) {
        if load {
            let v = if byte {
                bus.read8(addr) as u32
            } else {
                Self::load32(bus, addr)
            };
            bus.idle(1);
            self.regs.set(rd, v);
        } else if byte {
            bus.write8(addr, self.regs.get(rd) as u8);
        } else {
            bus.write32(addr, self.regs.get(rd));
        }
    }

    fn thumb_load_store_imm<B: Bus>(&mut self, bus: &mut B, op: u32) {
        let byte = op & (1 << 12) != 0;
        let load = op & (1 << 11) != 0;
        let imm = (op >> 6) & 0x1F;
        let rb = self.regs.get(((op >> 3) & 7) as usize);
        let rd = (op & 7) as usize;
        let addr = rb.wrapping_add(if byte { imm } else { imm << 2 });
        self.thumb_transfer(bus, rd, addr, load, byte);
    }

    fn thumb_load_store_half<B: Bus>(&mut self, bus: &mut B, op: u32) {
        let load = op & (1 << 11) != 0;
        let rb = self.regs.get(((op >> 3) & 7) as usize);
        let rd = (op & 7) as usize;
        let addr = rb.wrapping_add(((op >> 6) & 0x1F) << 1);
        if load {
            let v = Self::load16(bus, addr);
            bus.idle(1);
            self.regs.set(rd, v);
        } else {
            bus.write16(addr, self.regs.get(rd) as u16);
        }
    }

    fn thumb_load_store_sp<B: Bus>(&mut self, bus: &mut B, op: u32) {
        let load = op & (1 << 11) != 0;
        let rd = ((op >> 8) & 7) as usize;
        let addr = self.regs.sp().wrapping_add((op & 0xFF) << 2);
        self.thumb_transfer(bus, rd, addr, load, false);
    }

    fn thumb_push_pop<B: Bus>(&mut self, bus: &mut B, op: u32) {
        let load = op & (1 << 11) != 0;
        let extra = op & (1 << 8) != 0; // LR for PUSH, PC for POP
        let list = op & 0xFF;
        let count = list.count_ones() + extra as u32;
        let sp = self.regs.sp();

        if load {
            let mut addr = sp;
            for r in 0..8usize {
                if list & (1 << r) != 0 {
                    let v = bus.read32(addr);
                    self.regs.set(r, v);
                    addr = addr.wrapping_add(4);
                }
            }
            self.regs.set(SP, sp.wrapping_add(count * 4));
            let target = extra.then(|| bus.read32(addr));
            bus.idle(1); // follows the last transfer
            if let Some(v) = target {
                self.write_pc(bus, v & !1);
            }
        } else {
            let mut addr = sp.wrapping_sub(count * 4);
            self.regs.set(SP, addr);
            for r in 0..8usize {
                if list & (1 << r) != 0 {
                    bus.write32(addr, self.regs.get(r));
                    addr = addr.wrapping_add(4);
                }
            }
            if extra {
                bus.write32(addr, self.regs.get(LR));
            }
        }
    }

    fn thumb_block_transfer<B: Bus>(&mut self, bus: &mut B, op: u32) {
        let load = op & (1 << 11) != 0;
        let rb = ((op >> 8) & 7) as usize;
        let mut list = op & 0xFF;
        let base = self.regs.get(rb);

        // Empty list: R15 is transferred and the base grows by 0x40.
        let empty = list == 0;
        let count = if empty { 16 } else { list.count_ones() };
        let new_base = base.wrapping_add(count * 4);
        let mut addr = base & !3;

        if load {
            self.regs.set(rb, new_base); // the loaded Rb will overwrite this below
            if empty {
                let v = bus.read32(addr);
                bus.idle(1);
                self.write_pc(bus, v & !1);
                return;
            }
            for r in 0..8usize {
                if list & (1 << r) != 0 {
                    let v = bus.read32(addr);
                    self.regs.set(r, v);
                    addr = addr.wrapping_add(4);
                }
            }
            bus.idle(1); // follows the last transfer
        } else {
            if empty {
                // STMIA with an empty list stores PC + 2 (A+6)... in practice A+6 in Thumb.
                bus.write32(addr, self.regs.pc().wrapping_add(2));
                self.regs.set(rb, new_base);
                return;
            }
            let mut first = true;
            while list != 0 {
                let r = list.trailing_zeros() as usize;
                list &= list - 1;
                bus.write32(addr, self.regs.get(r));
                addr = addr.wrapping_add(4);
                if first {
                    self.regs.set(rb, new_base);
                    first = false;
                }
            }
        }
    }

    fn thumb_branch<B: Bus>(&mut self, bus: &mut B, op: u32) {
        match (op >> 11) & 3 {
            0 => {
                // B (unconditional)
                let off = (((op & 0x7FF) << 21) as i32 >> 20) as u32;
                let target = self.regs.pc().wrapping_add(off);
                self.write_pc(bus, target);
            }
            2 => {
                // BL, part 1: LR = PC + (offset << 12)
                let off = (((op & 0x7FF) << 21) as i32 >> 9) as u32;
                self.regs.set(LR, self.regs.pc().wrapping_add(off));
            }
            3 => {
                // BL, part 2
                let target = self.regs.lr().wrapping_add((op & 0x7FF) << 1);
                self.regs.set(LR, self.regs.pc().wrapping_sub(2) | 1);
                self.write_pc(bus, target);
            }
            _ => self.enter_undefined(bus), // BLX appears only in ARMv5
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::run_thumb;
    use crate::bus::Bus;

    #[test]
    fn mov_add_immediate() {
        // movs r0,#200 ; adds r0,#100
        let (cpu, _) = run_thumb(&[0x20C8, 0x3064], 2);
        assert_eq!(cpu.regs.get(0), 300);
    }

    #[test]
    fn shift_by_immediate_sets_carry() {
        // movs r0,#3 ; lsrs r1,r0,#1  -> r1=1, C=1
        let (cpu, _) = run_thumb(&[0x2003, 0x0841], 2);
        assert_eq!(cpu.regs.get(1), 1);
        assert!(cpu.regs.cpsr().c());
    }

    #[test]
    fn alu_ops_neg_and_mul() {
        // movs r0,#5 ; movs r1,#6 ; muls r0,r1 ; negs r2,r0
        let (cpu, _) = run_thumb(&[0x2005, 0x2106, 0x4348, 0x4242], 4);
        assert_eq!(cpu.regs.get(0), 30);
        assert_eq!(cpu.regs.get(2), (-30i32) as u32);
        assert!(cpu.regs.cpsr().n());
    }

    #[test]
    fn push_pop_roundtrip() {
        // movs r0,#1 ; movs r1,#2 ; push {r0,r1} ; movs r0,#0 ; movs r1,#0 ; pop {r2,r3}
        let prog = [0x2001, 0x2102, 0xB403, 0x2000, 0x2100, 0xBC0C];
        let (mut cpu, mut bus) = run_thumb(&prog, 0);
        cpu.regs.set(super::SP, 0x400);
        for _ in 0..6 {
            cpu.step(&mut bus);
        }
        assert_eq!((cpu.regs.get(2), cpu.regs.get(3)), (1, 2));
        assert_eq!(cpu.regs.sp(), 0x400);
    }

    #[test]
    fn conditional_branch_taken() {
        // movs r0,#0 ; beq +2 (skip next) ; movs r1,#1 ; movs r2,#2
        let (cpu, _) = run_thumb(&[0x2000, 0xD000, 0x2101, 0x2202], 3);
        assert_eq!(cpu.regs.get(1), 0);
        assert_eq!(cpu.regs.get(2), 2);
    }

    #[test]
    fn long_branch_with_link() {
        // 0: bl 0x10 (2 halfwords) ; ... ; 0x10: movs r0,#9
        let mut prog = vec![0xF000, 0xF806, 0, 0, 0, 0, 0, 0, 0x2009];
        prog.resize(16, 0);
        let (cpu, _) = run_thumb(&prog, 3);
        assert_eq!(cpu.regs.get(0), 9);
        assert_eq!(cpu.regs.lr(), 5); // address after BL (4) | 1
    }

    #[test]
    fn ldr_pc_relative_and_store_halfword() {
        // 0: ldr r0,[pc,#0] -> address (4 & !3) + 0 = 4 ; 2: strh r0,[r1,#0] ; 4: .word 0x12345678
        let prog = [0x4800, 0x8008, 0x5678, 0x1234];
        let (mut cpu, mut bus) = run_thumb(&prog, 0);
        cpu.regs.set(1, 0x100);
        for _ in 0..2 {
            cpu.step(&mut bus);
        }
        assert_eq!(cpu.regs.get(0), 0x1234_5678);
        assert_eq!(bus.read16(0x100), 0x5678);
    }
}
