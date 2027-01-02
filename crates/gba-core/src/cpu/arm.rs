//! Execution of 32-bit instructions (ARM state).

use super::{Cpu, LR, PC, alu, mulflags};
use crate::bus::Bus;

impl Cpu {
    pub(super) fn exec_arm<B: Bus>(&mut self, bus: &mut B, op: u32) {
        if !self.check_cond(op >> 28) {
            return;
        }

        match (op >> 25) & 7 {
            0b000 => {
                if op & 0x0FFF_FFF0 == 0x012F_FF10 {
                    self.arm_bx(bus, op);
                } else if op & 0x90 == 0x90 {
                    // bits 7 and 4 = 1: multiplications, SWP or halfword transfers
                    if op & 0x60 == 0 {
                        if op & 0x0FC0_00F0 == 0x0000_0090 {
                            self.arm_mul(bus, op);
                        } else if op & 0x0F80_00F0 == 0x0080_0090 {
                            self.arm_mull(bus, op);
                        } else if op & 0x0FB0_0FF0 == 0x0100_0090 {
                            self.arm_swp(bus, op);
                        } else {
                            self.enter_undefined(bus);
                        }
                    } else {
                        self.arm_halfword_transfer(bus, op);
                    }
                } else if op & 0x0190_0000 == 0x0100_0000 {
                    // "opcodes" TST/TEQ/CMP/CMN without the S bit = PSR transfer
                    if op & 0x0FBF_0FFF == 0x010F_0000 {
                        self.arm_mrs(op);
                    } else if op & 0x0FB0_FFF0 == 0x0120_F000 {
                        let v = self.regs.get((op & 0xF) as usize);
                        self.arm_msr(op, v);
                    } else {
                        self.enter_undefined(bus);
                    }
                } else {
                    self.arm_data_processing(bus, op);
                }
            }
            0b001 => {
                if op & 0x0190_0000 == 0x0100_0000 {
                    if op & 0x0FB0_F000 == 0x0320_F000 {
                        let v = (op & 0xFF).rotate_right(((op >> 8) & 0xF) * 2);
                        self.arm_msr(op, v);
                    } else {
                        self.enter_undefined(bus);
                    }
                } else {
                    self.arm_data_processing(bus, op);
                }
            }
            0b010 => self.arm_single_transfer(bus, op),
            0b011 => {
                if op & 0x10 != 0 {
                    self.enter_undefined(bus);
                } else {
                    self.arm_single_transfer(bus, op);
                }
            }
            0b100 => self.arm_block_transfer(bus, op),
            0b101 => {
                let offset = (((op & 0x00FF_FFFF) << 8) as i32 >> 6) as u32;
                let pc = self.regs.pc();
                if op & (1 << 24) != 0 {
                    self.regs.set(LR, pc.wrapping_sub(4));
                }
                self.write_pc(bus, pc.wrapping_add(offset));
            }
            0b110 => self.enter_undefined(bus), // coprocessors: none on the GBA
            _ => {
                if op & (1 << 24) != 0 {
                    self.software_interrupt(bus, ((op >> 16) & 0xFF) as u8);
                } else {
                    self.enter_undefined(bus);
                }
            }
        }
    }

    fn arm_bx<B: Bus>(&mut self, bus: &mut B, op: u32) {
        let target = self.regs.get((op & 0xF) as usize);
        self.regs.set_thumb(target & 1 != 0);
        self.write_pc(bus, target);
    }

    // ---- data processing ---------------------------------------------------

    fn arm_data_processing<B: Bus>(&mut self, bus: &mut B, op: u32) {
        let opcode = (op >> 21) & 0xF;
        let set_flags = op & (1 << 20) != 0;
        let rn = ((op >> 16) & 0xF) as usize;
        let rd = ((op >> 12) & 0xF) as usize;
        let carry_in = self.regs.cpsr().c();

        // With a shift by register, PC read as an operand gives A+12, not A+8.
        let mut pc_extra = 0;
        let (op2, shifter_carry) = if op & (1 << 25) != 0 {
            let rot = ((op >> 8) & 0xF) * 2;
            let v = (op & 0xFF).rotate_right(rot);
            (v, if rot == 0 { carry_in } else { v >> 31 != 0 })
        } else {
            let rm = (op & 0xF) as usize;
            let kind = (op >> 5) & 3;
            if op & 0x10 != 0 {
                bus.idle(1);
                pc_extra = 4;
                let amount = self.regs.get(((op >> 8) & 0xF) as usize);
                let v = self.regs.get(rm).wrapping_add(if rm == PC { 4 } else { 0 });
                alu::shift_reg(kind, v, amount, carry_in)
            } else {
                alu::shift_imm(kind, self.regs.get(rm), (op >> 7) & 0x1F, carry_in)
            }
        };
        let a = self
            .regs
            .get(rn)
            .wrapping_add(if rn == PC { pc_extra } else { 0 });

        let mut c = shifter_carry;
        let mut v = self.regs.cpsr().v();
        let mut arith = |(r, cc, vv): (u32, bool, bool)| {
            c = cc;
            v = vv;
            r
        };
        let result = match opcode {
            0x0 | 0x8 => a & op2,
            0x1 | 0x9 => a ^ op2,
            0x2 | 0xA => arith(alu::sub_with_flags(a, op2)),
            0x3 => arith(alu::sub_with_flags(op2, a)),
            0x4 | 0xB => arith(alu::add_with_carry(a, op2, false)),
            0x5 => arith(alu::add_with_carry(a, op2, carry_in)),
            0x6 => arith(alu::sbc_with_flags(a, op2, carry_in)),
            0x7 => arith(alu::sbc_with_flags(op2, a, carry_in)),
            0xC => a | op2,
            0xD => op2,
            0xE => a & !op2,
            _ => !op2,
        };

        let is_test = (0x8..=0xB).contains(&opcode);
        if set_flags {
            if rd == PC {
                // MOVS PC, LR and so on: return from an exception (CPSR := SPSR). Also applies to
                // TST/TEQ/CMP/CMN with Rd=15 ("TSTP" etc.): they change the mode, but do not
                // write a result or flush the pipeline (jsmolka arm, tests 234–235).
                self.regs.restore_cpsr_from_spsr();
            } else {
                let mut p = self.regs.cpsr();
                p.set_n(result >> 31 != 0);
                p.set_z(result == 0);
                p.set_c(c);
                p.set_v(v);
                self.regs.set_cpsr_flags(p);
            }
        }
        if !is_test {
            if rd == PC {
                self.write_pc(bus, result);
            } else {
                self.regs.set(rd, result);
            }
        }
    }

    // ---- transfer PSR ------------------------------------------------------

    fn arm_mrs(&mut self, op: u32) {
        let rd = ((op >> 12) & 0xF) as usize;
        let v = if op & (1 << 22) != 0 {
            self.regs.spsr()
        } else {
            self.regs.cpsr()
        };
        self.regs.set(rd, v.bits());
    }

    fn arm_msr(&mut self, op: u32, value: u32) {
        let fields = (op >> 16) & 0xF;
        let mut mask = 0;
        if fields & 0x8 != 0 {
            mask |= 0xF000_0000; // flags
        }
        if fields & 0x1 != 0 {
            mask |= 0x0000_00FF; // control bits (I, F, T, mode)
        }
        if op & (1 << 22) != 0 {
            let cur = self.regs.spsr().bits();
            self.regs.set_spsr((cur & !mask) | (value & mask));
        } else {
            // User mode can change only the flags.
            if !self.regs.mode().is_privileged() {
                mask &= 0xF000_0000;
            }
            let cur = self.regs.cpsr().bits();
            self.regs.set_cpsr((cur & !mask) | (value & mask));
        }
    }

    // ---- multiplications ----------------------------------------------------------

    /// Number of internal cycles of a multiplication, which depends on the "width" of the multiplier Rs.
    pub(crate) fn mul_cycles(rs: u32, signed: bool) -> u32 {
        let top = |mask: u32| rs & mask == 0 || (signed && rs & mask == mask);
        if top(0xFFFF_FF00) {
            1
        } else if top(0xFFFF_0000) {
            2
        } else if top(0xFF00_0000) {
            3
        } else {
            4
        }
    }

    fn arm_mul<B: Bus>(&mut self, bus: &mut B, op: u32) {
        let rd = ((op >> 16) & 0xF) as usize;
        let rn = ((op >> 12) & 0xF) as usize;
        let rs = self.regs.get(((op >> 8) & 0xF) as usize);
        let rm = self.regs.get((op & 0xF) as usize);
        let accumulate = op & (1 << 21) != 0;

        let accum = if accumulate { self.regs.get(rn) } else { 0 };
        let res = rm.wrapping_mul(rs).wrapping_add(accum);
        let cycles = Self::mul_cycles(rs, true);
        self.regs.set(rd, res);
        if op & (1 << 20) != 0 {
            self.set_nz(res);
            let mut p = self.regs.cpsr();
            p.set_c(if cycles == 4 {
                mulflags::carry_full(rs)
            } else {
                mulflags::carry_early(rm, rs, accum)
            });
            self.regs.set_cpsr_flags(p);
        }
        bus.idle(cycles + accumulate as u32);
    }

    fn arm_mull<B: Bus>(&mut self, bus: &mut B, op: u32) {
        let signed = op & (1 << 22) != 0;
        let accumulate = op & (1 << 21) != 0;
        let rdhi = ((op >> 16) & 0xF) as usize;
        let rdlo = ((op >> 12) & 0xF) as usize;
        let rs = self.regs.get(((op >> 8) & 0xF) as usize);
        let rm = self.regs.get((op & 0xF) as usize);

        let product = if signed {
            (rm as i32 as i64).wrapping_mul(rs as i32 as i64) as u64
        } else {
            (rm as u64) * (rs as u64)
        };
        let (accum_hi, accum_lo) = if accumulate {
            (self.regs.get(rdhi), self.regs.get(rdlo))
        } else {
            (0, 0)
        };
        let res = product.wrapping_add((u64::from(accum_hi) << 32) | u64::from(accum_lo));
        let cycles = Self::mul_cycles(rs, signed);
        self.regs.set(rdlo, res as u32);
        self.regs.set(rdhi, (res >> 32) as u32);
        if op & (1 << 20) != 0 {
            let mut p = self.regs.cpsr();
            p.set_n(res >> 63 != 0);
            p.set_z(res == 0);
            p.set_c(if cycles == 4 {
                mulflags::carry_full_long(rm, rs, accum_hi, signed)
            } else {
                mulflags::carry_early(rm, rs, accum_lo)
            });
            self.regs.set_cpsr_flags(p);
        }
        bus.idle(cycles + 1 + accumulate as u32);
    }

    // ---- transfers ---------------------------------------------------------

    fn arm_swp<B: Bus>(&mut self, bus: &mut B, op: u32) {
        let addr = self.regs.get(((op >> 16) & 0xF) as usize);
        let rd = ((op >> 12) & 0xF) as usize;
        let src = self.regs.get((op & 0xF) as usize);
        let old = if op & (1 << 22) != 0 {
            let old = bus.read8(addr) as u32;
            bus.write8(addr, src as u8);
            old
        } else {
            let old = Self::load32(bus, addr);
            bus.write32(addr, src);
            old
        };
        self.regs.set(rd, old);
        bus.idle(1);
    }

    fn arm_single_transfer<B: Bus>(&mut self, bus: &mut B, op: u32) {
        let reg_offset = op & (1 << 25) != 0;
        let pre = op & (1 << 24) != 0;
        let up = op & (1 << 23) != 0;
        let byte = op & (1 << 22) != 0;
        let writeback = op & (1 << 21) != 0;
        let load = op & (1 << 20) != 0;
        let rn = ((op >> 16) & 0xF) as usize;
        let rd = ((op >> 12) & 0xF) as usize;

        let offset = if reg_offset {
            let carry = self.regs.cpsr().c();
            alu::shift_imm(
                (op >> 5) & 3,
                self.regs.get((op & 0xF) as usize),
                (op >> 7) & 0x1F,
                carry,
            )
            .0
        } else {
            op & 0xFFF
        };
        let base = self.regs.get(rn);
        let offset_addr = if up {
            base.wrapping_add(offset)
        } else {
            base.wrapping_sub(offset)
        };
        let addr = if pre { offset_addr } else { base };
        // Post-indexing always writes back (the W bit then means "T").
        let do_writeback = writeback || !pre;

        if load {
            let value = if byte {
                bus.read8(addr) as u32
            } else {
                Self::load32(bus, addr)
            };
            bus.idle(1);
            if do_writeback {
                self.regs.set(rn, offset_addr);
            }
            // The loaded value wins over write-back when Rd == Rn.
            if rd == PC {
                self.write_pc(bus, value);
            } else {
                self.regs.set(rd, value);
            }
        } else {
            let mut value = self.regs.get(rd);
            if rd == PC {
                value = value.wrapping_add(4); // STR PC stores A+12
            }
            if byte {
                bus.write8(addr, value as u8);
            } else {
                bus.write32(addr, value);
            }
            if do_writeback {
                self.regs.set(rn, offset_addr);
            }
        }
    }

    fn arm_halfword_transfer<B: Bus>(&mut self, bus: &mut B, op: u32) {
        let pre = op & (1 << 24) != 0;
        let up = op & (1 << 23) != 0;
        let imm = op & (1 << 22) != 0;
        let writeback = op & (1 << 21) != 0;
        let load = op & (1 << 20) != 0;
        let rn = ((op >> 16) & 0xF) as usize;
        let rd = ((op >> 12) & 0xF) as usize;
        let kind = (op >> 5) & 3; // 1 = H, 2 = SB, 3 = SH

        if !load && kind != 1 {
            // LDRD/STRD appeared only in ARMv5TE
            self.enter_undefined(bus);
            return;
        }

        let offset = if imm {
            ((op >> 4) & 0xF0) | (op & 0xF)
        } else {
            self.regs.get((op & 0xF) as usize)
        };
        let base = self.regs.get(rn);
        let offset_addr = if up {
            base.wrapping_add(offset)
        } else {
            base.wrapping_sub(offset)
        };
        let addr = if pre { offset_addr } else { base };
        let do_writeback = writeback || !pre;

        if load {
            let value = match kind {
                1 => Self::load16(bus, addr),
                2 => bus.read8(addr) as i8 as i32 as u32,
                _ => Self::load16_signed(bus, addr),
            };
            bus.idle(1);
            if do_writeback {
                self.regs.set(rn, offset_addr);
            }
            if rd == PC {
                self.write_pc(bus, value);
            } else {
                self.regs.set(rd, value);
            }
        } else {
            let mut value = self.regs.get(rd);
            if rd == PC {
                value = value.wrapping_add(4);
            }
            bus.write16(addr, value as u16);
            if do_writeback {
                self.regs.set(rn, offset_addr);
            }
        }
    }

    fn arm_block_transfer<B: Bus>(&mut self, bus: &mut B, op: u32) {
        let pre = op & (1 << 24) != 0;
        let up = op & (1 << 23) != 0;
        let s_bit = op & (1 << 22) != 0;
        let writeback = op & (1 << 21) != 0;
        let load = op & (1 << 20) != 0;
        let rn = ((op >> 16) & 0xF) as usize;
        let mut list = op & 0xFFFF;

        // Empty list: hardware transfers only R15, and the base changes by 0x40.
        let count = if list == 0 { 16 } else { list.count_ones() };
        if list == 0 {
            list = 1 << 15;
        }

        let base = self.regs.get(rn);
        let size = count * 4;
        let (start, new_base) = match (up, pre) {
            (true, false) => (base, base.wrapping_add(size)),
            (true, true) => (base.wrapping_add(4), base.wrapping_add(size)),
            (false, false) => (
                base.wrapping_sub(size).wrapping_add(4),
                base.wrapping_sub(size),
            ),
            (false, true) => (base.wrapping_sub(size), base.wrapping_sub(size)),
        };
        let mut addr = start & !3;
        let has_pc = list & (1 << 15) != 0;
        // S without R15 in the LDM list, and every STM with S, use the User mode registers.
        let user_bank = s_bit && !(load && has_pc);

        if load {
            if writeback {
                self.regs.set(rn, new_base); // the loaded Rn will overwrite this later
            }
            for r in 0..16usize {
                if list & (1 << r) == 0 {
                    continue;
                }
                let value = bus.read32(addr);
                addr = addr.wrapping_add(4);
                // The internal cycle follows the last transfer.
                if list >> (r + 1) == 0 {
                    bus.idle(1);
                }
                if r == PC {
                    if s_bit {
                        self.regs.restore_cpsr_from_spsr();
                    }
                    self.write_pc(bus, value);
                } else if user_bank {
                    self.regs.set_user(r, value);
                } else {
                    self.regs.set(r, value);
                }
            }
        } else {
            let mut first = true;
            for r in 0..16usize {
                if list & (1 << r) == 0 {
                    continue;
                }
                let value = if r == PC {
                    self.regs.get(PC).wrapping_add(4) // A+12
                } else if user_bank {
                    self.regs.get_user(r)
                } else {
                    self.regs.get(r)
                };
                bus.write32(addr, value);
                addr = addr.wrapping_add(4);
                // The base is written after the first transfer: if Rn is
                // first in the list, the old value is stored, otherwise the new one.
                if first && writeback {
                    self.regs.set(rn, new_base);
                }
                first = false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::run_arm;
    use crate::cpu::Mode;

    #[test]
    fn mov_and_add_immediate() {
        // mov r0, #5 ; add r1, r0, #3
        let (cpu, _) = run_arm(&[0xE3A0_0005, 0xE280_1003], 2);
        assert_eq!(cpu.regs.get(0), 5);
        assert_eq!(cpu.regs.get(1), 8);
    }

    #[test]
    fn subs_sets_flags() {
        // mov r0, #1 ; subs r1, r0, #2  -> 0xFFFFFFFF, N=1, C=0
        let (cpu, _) = run_arm(&[0xE3A0_0001, 0xE250_1002], 2);
        assert_eq!(cpu.regs.get(1), 0xFFFF_FFFF);
        let p = cpu.regs.cpsr();
        assert!(p.n() && !p.z() && !p.c() && !p.v());
    }

    #[test]
    fn conditional_execution_skips_instruction() {
        // movs r0,#0 (Z=1) ; movne r1,#1 ; moveq r2,#2
        let (cpu, _) = run_arm(&[0xE3B0_0000, 0x13A0_1001, 0x03A0_2002], 3);
        assert_eq!((cpu.regs.get(1), cpu.regs.get(2)), (0, 2));
    }

    #[test]
    fn branch_and_link() {
        // 0: bl +8 (-> 0x10) ; 4: mov r0,#1 ; 8,C: nop ; 0x10: mov r1,#7
        let (cpu, _) = run_arm(&[0xEB00_0002, 0xE3A0_0001, 0, 0, 0xE3A0_1007], 2);
        assert_eq!(cpu.regs.get(1), 7);
        assert_eq!(cpu.regs.lr(), 4);
        assert_eq!(cpu.regs.get(0), 0);
    }

    #[test]
    fn ldr_str_with_writeback_and_rotation() {
        // mov r0,#0x100 ; mov r1,#0xAB ; str r1,[r0,#4]! ; ldr r2,[r0,#1]
        let prog = [0xE3A0_0C01, 0xE3A0_10AB, 0xE5A0_1004, 0xE590_2001];
        let (cpu, mut bus) = run_arm(&prog, 4);
        use crate::bus::Bus;
        assert_eq!(bus.read32(0x104), 0xAB);
        assert_eq!(cpu.regs.get(0), 0x104);
        // unaligned LDR: 0x000000AB rotated right by 8
        assert_eq!(cpu.regs.get(2), 0xAB00_0000);
    }

    #[test]
    fn stm_ldm_roundtrip() {
        // mov r0,#0x200 ; mov r1,#1 ; mov r2,#2 ; stmia r0!,{r1,r2} ; ldmdb r0!,{r3,r4}
        let prog = [
            0xE3A0_0C02,
            0xE3A0_1001,
            0xE3A0_2002,
            0xE8A0_0006,
            0xE930_0018,
        ];
        let (cpu, _) = run_arm(&prog, 5);
        assert_eq!((cpu.regs.get(3), cpu.regs.get(4)), (1, 2));
        assert_eq!(cpu.regs.get(0), 0x200);
    }

    #[test]
    fn multiply_and_long_multiply() {
        // mov r0,#6 ; mov r1,#7 ; mul r2,r0,r1 ; umull r3,r4,r0,r1
        let prog = [0xE3A0_0006, 0xE3A0_1007, 0xE002_0190, 0xE084_3190];
        let (cpu, _) = run_arm(&prog, 4);
        assert_eq!(cpu.regs.get(2), 42);
        assert_eq!((cpu.regs.get(3), cpu.regs.get(4)), (42, 0));
    }

    #[test]
    fn swi_without_hle_enters_supervisor() {
        let (cpu, _) = run_arm(&[0xEF00_0005], 1);
        assert_eq!(cpu.regs.mode(), Mode::Supervisor);
        assert_eq!(cpu.regs.lr(), 4);
        assert_eq!(cpu.regs.pc(), 8 + 8);
    }

    #[test]
    fn bx_switches_to_thumb() {
        // mov r0,#0x21 ; bx r0
        let (cpu, _) = run_arm(&[0xE3A0_0021, 0xE12F_FF10], 2);
        assert!(cpu.regs.thumb());
        assert_eq!(cpu.regs.pc(), 0x20 + 4);
    }

    #[test]
    fn msr_mrs_roundtrip_in_system_mode() {
        // mov r0,#0xF0000000 ; msr cpsr_f, r0 ; mrs r1, cpsr
        let prog = [0xE3A0_020F, 0xE128_F000, 0xE10F_1000];
        let (cpu, _) = run_arm(&prog, 3);
        assert_eq!(cpu.regs.get(1), 0xF000_001F);
    }
}
