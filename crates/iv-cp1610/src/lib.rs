//! General Instrument CP1610 (CP-1600) 16-bit microprocessor, written from scratch from
//! General Instrument's *Series 1600 Microprocessor System (CP-1600) Users Manual* (May 1975)
//! and public Intellivision hardware documentation.
//!
//! Architecture summary:
//! - Eight 16-bit registers `R0`–`R7`:
//!   - `R0`–`R3`: general-purpose registers (shifts/rotates and `GSWD` target only `R0`–`R3`).
//!   - `R4`, `R5`: auto-increment indirect pointers (`@R4`, `@R5` post-increment by 1, or by 2
//!     under `SDBD` reads).
//!   - `R6`: stack pointer (`MVO@ R6` / `PSHR` post-increments; indirect reads via `R6` / `PULR`
//!     pre-decrement).
//!   - `R7`: program counter (`PC`); indirect reads through `R7` are immediate-mode instructions.
//! - 10-bit instruction opcodes ("decles"): every fetched opcode is masked to bits `9..=0`.
//! - Four programmer-visible status flags: Sign (`S`), Zero (`Z`), Overflow (`O`), Carry (`C`),
//!   plus internal Interrupt Enable (`I`), Double-Byte Data (`D`, set by `SDBD` for one
//!   instruction), and per-instruction interruptibility.
//! - Notable hardware rules:
//!   - `SWAP`, `SLR`, `SAR`, `RRC`, and `SARC` set the Sign flag `S` from bit 7 rather than bit 15.
//!   - `SUB` and `CMP` compute `dst - src` (`dst + !src + 1`) with `C = 1` when no borrow occurs
//!     (`dst >= src`).
//!   - Backward relative branches (`d = 1`) compute `PC = PC + !disp` (`PC - disp - 1`).
//!   - `SDBD` applies only to indirect read instructions (`mmm != 0`, `op != MVO`), reading two
//!     consecutive low bytes `(lo | (hi << 8))` and advancing auto-increment registers by 2.
#![forbid(unsafe_code)]

use forge_state::{StateIo, Stateful};

/// Hardware reset vector of the Intellivision CP1610 (start of EXEC ROM).
pub const RESET_VECTOR: u16 = 0x1000;

/// Hardware maskable interrupt (`INTRM`) vector of the Intellivision CP1610.
pub const IRQ_VECTOR: u16 = 0x1004;

/// Memory and interrupt interface for the CP1610 CPU.
pub trait Bus {
    /// Reads a 16-bit word from `addr` (10-bit ROMs return 0 in bits 15..=10; 8-bit RAM returns 0
    /// in bits 15..=8).
    fn read(&mut self, addr: u16) -> u16;

    /// Fetches a 16-bit instruction or immediate operand word from `addr` (defaults to [`Bus::read`]).
    fn fetch(&mut self, addr: u16) -> u16 {
        self.read(addr)
    }

    /// Writes a 16-bit word to `addr`.
    fn write(&mut self, addr: u16, value: u16);

    /// Returns `true` while a maskable interrupt (`INTRM`) is pending and unacknowledged.
    fn irq_pending(&self) -> bool {
        false
    }

    /// Called when the CPU acknowledges `INTRM` (`IAK` bus phase).
    fn ack_irq(&mut self) {}

    /// Evaluates external branch condition `cond` (`0..=15`) for `BEXT`. Unconnected (`false`) on
    /// the Intellivision.
    fn bext(&self, _cond: u8) -> bool {
        false
    }
}

/// General Instrument CP1610 CPU state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cp1610 {
    /// General-purpose registers `R0`–`R7` (`R6` = SP, `R7` = PC).
    pub r: [u16; 8],
    /// Sign flag (`S`).
    pub flag_s: bool,
    /// Zero flag (`Z`).
    pub flag_z: bool,
    /// Overflow flag (`O`).
    pub flag_o: bool,
    /// Carry flag (`C`).
    pub flag_c: bool,
    /// Interrupt enable flag (`I`), controlled by `EIS`/`DIS` and `JE`/`JD`/`JSRE`/`JSRD`.
    pub flag_i: bool,
    /// Double-byte data flag (`D`), set by `SDBD` and cleared after the following instruction.
    pub flag_d: bool,
    /// Whether an interrupt may be taken before the next instruction (set by interruptible
    /// instructions, cleared by non-interruptible ones such as `SDBD`, `EIS`, `DIS`, `MVO*`,
    /// shifts/rotates, and `JE`/`JD`/`JSRE`/`JSRD`).
    pub interruptible: bool,
    /// Set by `HLT`; cleared by reset or an accepted interrupt.
    pub halted: bool,
}

impl Default for Cp1610 {
    fn default() -> Self {
        Self::new()
    }
}

impl Cp1610 {
    /// Creates a freshly reset CP1610 with `R7 = RESET_VECTOR` (`$1000`).
    #[must_use]
    pub fn new() -> Self {
        let mut cpu = Self {
            r: [0; 8],
            flag_s: false,
            flag_z: false,
            flag_o: false,
            flag_c: false,
            flag_i: false,
            flag_d: false,
            interruptible: false,
            halted: false,
        };
        cpu.reset();
        cpu
    }

    /// Resets the CPU to power-on state (`R7 = $1000`, interrupts disabled, flags cleared).
    pub fn reset(&mut self) {
        self.r = [0; 8];
        self.r[7] = RESET_VECTOR;
        self.flag_s = false;
        self.flag_z = false;
        self.flag_o = false;
        self.flag_c = false;
        self.flag_i = false;
        self.flag_d = false;
        self.interruptible = false;
        self.halted = false;
    }

    /// Returns the program counter (`R7`).
    #[inline]
    #[must_use]
    pub fn pc(&self) -> u16 {
        self.r[7]
    }

    /// Sets the program counter (`R7`).
    #[inline]
    pub fn set_pc(&mut self, addr: u16) {
        self.r[7] = addr;
    }

    /// Returns the stack pointer (`R6`).
    #[inline]
    #[must_use]
    pub fn sp(&self) -> u16 {
        self.r[6]
    }

    /// Packs `(S, Z, O, C)` into the low status nibble at bits `7..=4` (replicated in `15..=12`
    /// by `GSWD`).
    #[inline]
    #[must_use]
    pub fn status_byte(&self) -> u8 {
        (u8::from(self.flag_s) << 7)
            | (u8::from(self.flag_z) << 6)
            | (u8::from(self.flag_o) << 5)
            | (u8::from(self.flag_c) << 4)
    }

    /// Restores `(S, Z, O, C)` from bits `7..=4` of `val` (as `RSWD` does).
    #[inline]
    pub fn set_status_from(&mut self, val: u16) {
        self.flag_s = (val & 0x0080) != 0;
        self.flag_z = (val & 0x0040) != 0;
        self.flag_o = (val & 0x0020) != 0;
        self.flag_c = (val & 0x0010) != 0;
    }

    /// Fetches the next 16-bit word at `R7` and advances `R7`.
    #[inline]
    fn fetch(&mut self, bus: &mut impl Bus) -> u16 {
        let addr = self.r[7];
        self.r[7] = addr.wrapping_add(1);
        bus.fetch(addr)
    }

    /// Sets `S` (bit 15) and `Z` from a 16-bit result.
    #[inline]
    fn set_sz16(&mut self, res: u16) {
        self.flag_s = (res & 0x8000) != 0;
        self.flag_z = res == 0;
    }

    /// Sets `S` (**bit 7**) and `Z` (full 16-bit zero) — used by `SWAP`, `SLR`, `SAR`, `RRC`,
    /// and `SARC` per the CP-1600 manual.
    #[inline]
    fn set_sz8(&mut self, res: u16) {
        self.flag_s = (res & 0x0080) != 0;
        self.flag_z = res == 0;
    }

    /// Computes `a + b` and sets `S`, `Z`, `C`, `O`.
    #[inline]
    fn alu_add(&mut self, a: u16, b: u16) -> u16 {
        let sum = u32::from(a) + u32::from(b);
        let res = sum as u16;
        self.set_sz16(res);
        self.flag_c = sum > 0xFFFF;
        self.flag_o = ((!(a ^ b)) & (a ^ res) & 0x8000) != 0;
        res
    }

    /// Computes `dst - src` (`dst + !src + 1`) and sets `S`, `Z`, `C` (1 = no borrow), `O`.
    #[inline]
    fn alu_sub(&mut self, dst: u16, src: u16) -> u16 {
        let res = dst.wrapping_sub(src);
        self.set_sz16(res);
        self.flag_c = dst >= src;
        self.flag_o = ((dst ^ src) & (dst ^ res) & 0x8000) != 0;
        res
    }

    /// Executes one CP1610 instruction (or takes a pending `INTRM` interrupt if interruptible and
    /// enabled). Returns the number of CPU cycles elapsed.
    pub fn step(&mut self, bus: &mut impl Bus) -> u32 {
        // Check for a pending maskable interrupt when allowed.
        if self.flag_i && (self.interruptible || self.halted) && bus.irq_pending() {
            bus.ack_irq();
            self.halted = false;
            self.flag_d = false;
            self.interruptible = false;
            let sp = self.r[6];
            bus.write(sp, self.r[7]);
            self.r[6] = sp.wrapping_add(1);
            self.r[7] = IRQ_VECTOR;
            return 12;
        }

        if self.halted {
            return 4;
        }

        let sdbd = self.flag_d;
        self.flag_d = false;

        let op = self.fetch(bus) & 0x03FF;

        // 0x000..=0x007: Implied control & Jump/JSR escape.
        if op < 0x008 {
            return self.exec_control(op, bus);
        }

        // 0x008..=0x03F: Single-register ALU, GSWD, NOP, SIN, RSWD.
        if op < 0x040 {
            return self.exec_single_reg(op);
        }

        // 0x040..=0x07F: Shifts and rotates (R0..R3 only, 1 or 2 bits, non-interruptible).
        if op < 0x080 {
            return self.exec_shift(op);
        }

        // 0x080..=0x1FF: Register-to-register (MOVR, ADDR, SUBR, CMPR, ANDR, XORR).
        if op < 0x200 {
            return self.exec_reg_reg(op);
        }

        // 0x200..=0x23F: Conditional branches & BEXT.
        if op < 0x240 {
            return self.exec_branch(op, bus);
        }

        // 0x240..=0x3FF: Direct, indirect, and immediate memory reference.
        self.exec_mem(op, sdbd, bus)
    }

    /// Executes `0x000..=0x007`.
    fn exec_control(&mut self, op: u16, bus: &mut impl Bus) -> u32 {
        match op {
            0x000 => {
                // HLT
                self.halted = true;
                self.interruptible = false;
                4
            }
            0x001 => {
                // SDBD
                self.flag_d = true;
                self.interruptible = false;
                4
            }
            0x002 => {
                // EIS
                self.flag_i = true;
                self.interruptible = false;
                4
            }
            0x003 => {
                // DIS
                self.flag_i = false;
                self.interruptible = false;
                4
            }
            0x004 => {
                // J / JE / JD / JSR / JSRE / JSRD (3-word instruction)
                let w1 = self.fetch(bus) & 0x03FF;
                let w2 = self.fetch(bus) & 0x03FF;
                let ret_sel = (w1 >> 8) & 0x03;
                let int_sel = w1 & 0x03;
                let target = ((w1 & 0x00FC) << 8) | w2;
                let ret_pc = self.r[7];
                if ret_sel < 3 {
                    self.r[4 + usize::from(ret_sel)] = ret_pc;
                }
                match int_sel {
                    1 => {
                        self.flag_i = true;
                        self.interruptible = false;
                    }
                    2 => {
                        self.flag_i = false;
                        self.interruptible = false;
                    }
                    _ => {
                        self.interruptible = true;
                    }
                }
                self.r[7] = target;
                12
            }
            0x005 => {
                // TCI (Terminate Current Interrupt — NOP on Intellivision)
                self.interruptible = false;
                4
            }
            0x006 => {
                // CLRC
                self.flag_c = false;
                self.interruptible = false;
                4
            }
            0x007 => {
                // SETC
                self.flag_c = true;
                self.interruptible = false;
                4
            }
            _ => unreachable!(),
        }
    }

    /// Executes `0x008..=0x03F`.
    fn exec_single_reg(&mut self, op: u16) -> u32 {
        let reg = usize::from(op & 0x07);
        match op & 0x038 {
            0x008 => {
                // INCR Rd
                let res = self.r[reg].wrapping_add(1);
                self.r[reg] = res;
                self.set_sz16(res);
                self.interruptible = true;
                6
            }
            0x010 => {
                // DECR Rd
                let res = self.r[reg].wrapping_sub(1);
                self.r[reg] = res;
                self.set_sz16(res);
                self.interruptible = true;
                6
            }
            0x018 => {
                // COMR Rd
                let res = !self.r[reg];
                self.r[reg] = res;
                self.set_sz16(res);
                self.interruptible = true;
                6
            }
            0x020 => {
                // NEGR Rd (0 - Rd)
                let val = self.r[reg];
                let res = self.alu_sub(0, val);
                self.r[reg] = res;
                self.interruptible = true;
                6
            }
            0x028 => {
                // ADCR Rd (Rd + C)
                let val = self.r[reg];
                let res = self.alu_add(val, u16::from(self.flag_c));
                self.r[reg] = res;
                self.interruptible = true;
                6
            }
            0x030 => {
                match op & 0x07 {
                    0..=3 => {
                        // GSWD Rd (R0..R3)
                        let sw = u16::from(self.status_byte());
                        self.r[reg] = (sw << 8) | sw;
                        self.interruptible = true;
                        6
                    }
                    4 | 5 => {
                        // NOP
                        self.interruptible = false;
                        6
                    }
                    _ => {
                        // SIN (Software Interrupt — NOP on Intellivision)
                        self.interruptible = false;
                        6
                    }
                }
            }
            0x038 => {
                // RSWD Rd
                let val = self.r[reg];
                self.set_status_from(val);
                self.interruptible = true;
                6
            }
            _ => unreachable!(),
        }
    }

    /// Executes `0x040..=0x07F` (shifts and rotates on `R0`–`R3`, non-interruptible).
    fn exec_shift(&mut self, op: u16) -> u32 {
        let reg = usize::from(op & 0x03);
        let two = (op & 0x04) != 0;
        let val = self.r[reg];
        let old_c = self.flag_c;
        let old_o = self.flag_o;

        let res = match (op >> 3) & 0x07 {
            0 => {
                // SWAP Rd, 1|2
                let r = if two {
                    let lo = val & 0x00FF;
                    (lo << 8) | lo
                } else {
                    val.rotate_left(8)
                };
                self.set_sz8(r);
                r
            }
            1 => {
                // SLL Rd, 1|2
                let r = if two { val << 2 } else { val << 1 };
                self.set_sz16(r);
                r
            }
            2 => {
                // RLC Rd, 1|2
                let r = if two {
                    self.flag_c = (val & 0x8000) != 0;
                    self.flag_o = (val & 0x4000) != 0;
                    (val << 2) | (u16::from(old_c) << 1) | u16::from(old_o)
                } else {
                    self.flag_c = (val & 0x8000) != 0;
                    (val << 1) | u16::from(old_c)
                };
                self.set_sz16(r);
                r
            }
            3 => {
                // SLLC Rd, 1|2
                let r = if two {
                    self.flag_c = (val & 0x8000) != 0;
                    self.flag_o = (val & 0x4000) != 0;
                    val << 2
                } else {
                    self.flag_c = (val & 0x8000) != 0;
                    val << 1
                };
                self.set_sz16(r);
                r
            }
            4 => {
                // SLR Rd, 1|2
                let r = if two { val >> 2 } else { val >> 1 };
                self.set_sz8(r);
                r
            }
            5 => {
                // SAR Rd, 1|2
                let r = if two { ((val as i16) >> 2) as u16 } else { ((val as i16) >> 1) as u16 };
                self.set_sz8(r);
                r
            }
            6 => {
                // RRC Rd, 1|2: bit 0 -> C, bit 1 -> O (and for 2-bit rotate: old O -> bit 15,
                // old C -> bit 14, matching `SARC R1, 2; RRC R0, 2` 32-bit right shift).
                let r = if two {
                    self.flag_c = (val & 0x0001) != 0;
                    self.flag_o = (val & 0x0002) != 0;
                    (val >> 2) | (u16::from(old_o) << 15) | (u16::from(old_c) << 14)
                } else {
                    self.flag_c = (val & 0x0001) != 0;
                    (val >> 1) | (u16::from(old_c) << 15)
                };
                self.set_sz8(r);
                r
            }
            7 => {
                // SARC Rd, 1|2: bit 0 -> C, bit 1 -> O.
                let r = if two {
                    self.flag_c = (val & 0x0001) != 0;
                    self.flag_o = (val & 0x0002) != 0;
                    ((val as i16) >> 2) as u16
                } else {
                    self.flag_c = (val & 0x0001) != 0;
                    ((val as i16) >> 1) as u16
                };
                self.set_sz8(r);
                r
            }
            _ => unreachable!(),
        };

        self.r[reg] = res;
        self.interruptible = false;
        if two { 8 } else { 6 }
    }

    /// Executes `0x080..=0x1FF` (register-to-register).
    fn exec_reg_reg(&mut self, op: u16) -> u32 {
        let src = usize::from((op >> 3) & 0x07);
        let dst = usize::from(op & 0x07);
        let s = self.r[src];
        let d = self.r[dst];

        match op >> 6 {
            2 => {
                // MOVR Rs, Rd
                self.r[dst] = s;
                self.set_sz16(s);
            }
            3 => {
                // ADDR Rs, Rd
                self.r[dst] = self.alu_add(d, s);
            }
            4 => {
                // SUBR Rs, Rd
                self.r[dst] = self.alu_sub(d, s);
            }
            5 => {
                // CMPR Rs, Rd
                let _ = self.alu_sub(d, s);
            }
            6 => {
                // ANDR Rs, Rd
                let res = d & s;
                self.r[dst] = res;
                self.set_sz16(res);
            }
            7 => {
                // XORR Rs, Rd
                let res = d ^ s;
                self.r[dst] = res;
                self.set_sz16(res);
            }
            _ => unreachable!(),
        }

        self.interruptible = true;
        if dst >= 6 && (op >> 6) != 5 { 7 } else { 6 }
    }

    /// Executes `0x200..=0x23F` (conditional branches and `BEXT`).
    fn exec_branch(&mut self, op: u16, bus: &mut impl Bus) -> u32 {
        let disp = self.fetch(bus);
        let backward = (op & 0x0020) != 0;
        let external = (op & 0x0010) != 0;
        let cond_code = (op & 0x000F) as u8;

        let taken = if external {
            bus.bext(cond_code)
        } else {
            let base = match cond_code & 0x07 {
                0 => true,                                        // B / NOPP
                1 => self.flag_c,                                 // BC / BNC
                2 => self.flag_o,                                 // BOV / BNOV
                3 => !self.flag_s,                                // BPL / BMI
                4 => self.flag_z,                                 // BZE / BNZE
                5 => self.flag_s != self.flag_o,                  // BLT / BGE
                6 => self.flag_z || (self.flag_s != self.flag_o), // BLE / BGT
                7 => self.flag_s != self.flag_c,                  // BUSC / BESC
                _ => unreachable!(),
            };
            if (cond_code & 0x08) != 0 { !base } else { base }
        };

        self.interruptible = true;
        if taken {
            if backward {
                self.r[7] = self.r[7].wrapping_add(!disp);
            } else {
                self.r[7] = self.r[7].wrapping_add(disp);
            }
            9
        } else {
            7
        }
    }

    /// Executes `0x240..=0x3FF` (direct, indirect, and immediate memory reference).
    fn exec_mem(&mut self, op: u16, sdbd: bool, bus: &mut impl Bus) -> u32 {
        let kind = (op >> 6) & 0x07; // 1=MVO, 2=MVI, 3=ADD, 4=SUB, 5=CMP, 6=AND, 7=XOR
        let mode = usize::from((op >> 3) & 0x07);
        let reg = usize::from(op & 0x07);

        // MVO / MVO@ / MVOI (store — never sets flags, ignores SDBD, non-interruptible).
        if kind == 1 {
            self.interruptible = false;
            let val = self.r[reg];
            if mode == 0 {
                let addr = self.fetch(bus);
                bus.write(addr, val);
                return 11;
            }
            let addr = self.r[mode];
            bus.write(addr, val);
            if mode >= 4 {
                self.r[mode] = addr.wrapping_add(1);
            }
            return 9;
        }

        // Read operand from memory (direct, indirect, or immediate).
        let (operand, cycles) = if mode == 0 {
            // Direct addressing (SDBD does not apply to direct addressing).
            let addr = self.fetch(bus);
            (bus.read(addr), 10)
        } else if mode == 6 {
            // Stack pop (pre-decrement R6).
            if sdbd {
                self.r[6] = self.r[6].wrapping_sub(1);
                let hi = bus.read(self.r[6]) & 0x00FF;
                self.r[6] = self.r[6].wrapping_sub(1);
                let lo = bus.read(self.r[6]) & 0x00FF;
                ((hi << 8) | lo, 13)
            } else {
                self.r[6] = self.r[6].wrapping_sub(1);
                (bus.read(self.r[6]), 11)
            }
        } else if sdbd {
            let addr = self.r[mode];
            let lo = if mode == 7 { bus.fetch(addr) } else { bus.read(addr) } & 0x00FF;
            let hi = if mode == 7 {
                bus.fetch(addr.wrapping_add(1))
            } else {
                bus.read(addr.wrapping_add(1))
            } & 0x00FF;
            if mode >= 4 {
                self.r[mode] = addr.wrapping_add(2);
            }
            ((hi << 8) | lo, 10)
        } else {
            let addr = self.r[mode];
            let val = if mode == 7 { bus.fetch(addr) } else { bus.read(addr) };
            if mode >= 4 {
                self.r[mode] = addr.wrapping_add(1);
            }
            (val, 8)
        };

        let dst = self.r[reg];
        match kind {
            2 => {
                // MVI / MVI@ / MVII (does NOT modify flags!)
                self.r[reg] = operand;
            }
            3 => {
                // ADD / ADD@ / ADDI
                self.r[reg] = self.alu_add(dst, operand);
            }
            4 => {
                // SUB / SUB@ / SUBI
                self.r[reg] = self.alu_sub(dst, operand);
            }
            5 => {
                // CMP / CMP@ / CMPI
                let _ = self.alu_sub(dst, operand);
            }
            6 => {
                // AND / AND@ / ANDI
                let res = dst & operand;
                self.r[reg] = res;
                self.set_sz16(res);
            }
            7 => {
                // XOR / XOR@ / XORI
                let res = dst ^ operand;
                self.r[reg] = res;
                self.set_sz16(res);
            }
            _ => unreachable!(),
        }

        self.interruptible = true;
        cycles
    }
}

impl Stateful for Cp1610 {
    fn state(&mut self, io: &mut StateIo) {
        self.r.state(io);
        self.flag_s.state(io);
        self.flag_z.state(io);
        self.flag_o.state(io);
        self.flag_c.state(io);
        self.flag_i.state(io);
        self.flag_d.state(io);
        self.interruptible.state(io);
        self.halted.state(io);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FlatBus {
        mem: Vec<u16>,
        irq: bool,
        acked: usize,
    }

    impl FlatBus {
        fn new() -> Self {
            Self { mem: vec![0; 65536], irq: false, acked: 0 }
        }

        fn load(&mut self, base: u16, words: &[u16]) {
            for (i, &w) in words.iter().enumerate() {
                self.mem[usize::from(base.wrapping_add(i as u16))] = w;
            }
        }
    }

    impl Bus for FlatBus {
        fn read(&mut self, addr: u16) -> u16 {
            self.mem[usize::from(addr)]
        }

        fn write(&mut self, addr: u16, value: u16) {
            self.mem[usize::from(addr)] = value;
        }

        fn irq_pending(&self) -> bool {
            self.irq
        }

        fn ack_irq(&mut self) {
            self.irq = false;
            self.acked += 1;
        }
    }

    #[test]
    fn mvii_and_sdbd_mvii_load_10bit_and_16bit_immediates() {
        let mut bus = FlatBus::new();
        // 0x2B8 = MVII R0 (op=2, mode=7, reg=0)
        // 0x001 = SDBD
        // 0x2B9 = MVII R1
        bus.load(0x5000, &[0x02B8, 0x0123, 0x0001, 0x02B9, 0x00CD, 0x00AB]);
        let mut cpu = Cp1610::new();
        cpu.set_pc(0x5000);

        assert_eq!(cpu.step(&mut bus), 8);
        assert_eq!(cpu.r[0], 0x0123);
        assert_eq!(cpu.pc(), 0x5002);

        assert_eq!(cpu.step(&mut bus), 4);
        assert!(cpu.flag_d);
        assert!(!cpu.interruptible);

        assert_eq!(cpu.step(&mut bus), 10);
        assert_eq!(cpu.r[1], 0xABCD);
        assert!(!cpu.flag_d);
        assert_eq!(cpu.pc(), 0x5006);
    }

    #[test]
    fn stack_push_post_increments_and_pop_pre_decrements() {
        let mut bus = FlatBus::new();
        // PSHR R0 = MVO@ R0, R6 = (1<<6) | (6<<3) | 0 + 0x200 = 0x270
        // PULR R1 = MVI@ R6, R1 = (2<<6) | (6<<3) | 1 + 0x200 = 0x2B1
        bus.load(0x5000, &[0x0270, 0x02B1]);
        let mut cpu = Cp1610::new();
        cpu.set_pc(0x5000);
        cpu.r[0] = 0xBEEF;
        cpu.r[6] = 0x02F0;

        assert_eq!(cpu.step(&mut bus), 9);
        assert_eq!(cpu.r[6], 0x02F1);
        assert_eq!(bus.mem[0x02F0], 0xBEEF);
        assert!(!cpu.interruptible, "PSHR/MVO@ is non-interruptible");

        assert_eq!(cpu.step(&mut bus), 11);
        assert_eq!(cpu.r[6], 0x02F0);
        assert_eq!(cpu.r[1], 0xBEEF);
    }

    #[test]
    fn auto_increment_r4_advances_by_one_normally_and_two_under_sdbd() {
        let mut bus = FlatBus::new();
        bus.load(0x0200, &[0x1234, 0x0056, 0x0078]);
        // MVI@ R4, R0 = 0x2A0; SDBD = 0x001; MVI@ R4, R1 = 0x2A1
        bus.load(0x5000, &[0x02A0, 0x0001, 0x02A1]);
        let mut cpu = Cp1610::new();
        cpu.set_pc(0x5000);
        cpu.r[4] = 0x0200;

        cpu.step(&mut bus);
        assert_eq!(cpu.r[0], 0x1234);
        assert_eq!(cpu.r[4], 0x0201);

        cpu.step(&mut bus);
        cpu.step(&mut bus);
        assert_eq!(cpu.r[1], 0x7856);
        assert_eq!(cpu.r[4], 0x0203);
    }

    #[test]
    fn sub_and_cmp_set_carry_when_no_borrow_and_overflow_on_signed_wrap() {
        let mut bus = FlatBus::new();
        // CMPR R1, R0 = 0x148 (src=R1, dst=R0 -> R0 - R1)
        bus.load(0x5000, &[0x0148, 0x0148, 0x0148]);
        let mut cpu = Cp1610::new();
        cpu.set_pc(0x5000);

        // 10 - 3 = 7 -> C=1, Z=0, S=0, O=0
        cpu.r[0] = 10;
        cpu.r[1] = 3;
        cpu.step(&mut bus);
        assert!(cpu.flag_c && !cpu.flag_z && !cpu.flag_s && !cpu.flag_o);

        // 3 - 10 = -7 -> C=0 (borrow), S=1, O=0
        cpu.r[0] = 3;
        cpu.r[1] = 10;
        cpu.step(&mut bus);
        assert!(!cpu.flag_c && cpu.flag_s && !cpu.flag_o);

        // 0x8000 - 1 = 0x7FFF -> signed overflow (O=1), C=1, S=0
        cpu.r[0] = 0x8000;
        cpu.r[1] = 1;
        cpu.step(&mut bus);
        assert!(cpu.flag_c && !cpu.flag_s && cpu.flag_o);
    }

    #[test]
    fn forward_and_backward_branches_use_cp1610_displacement_rules() {
        let mut bus = FlatBus::new();
        // 0x5000: B +3 -> 0x0200, 0x0003 -> jumps to 0x5002 + 3 = 0x5005
        // 0x5005: B -6 (backward) -> 0x0220, 0x0006 -> jumps to 0x5007 - 6 - 1 = 0x5000
        bus.load(0x5000, &[0x0200, 0x0003]);
        bus.load(0x5005, &[0x0220, 0x0006]);
        let mut cpu = Cp1610::new();
        cpu.set_pc(0x5000);

        assert_eq!(cpu.step(&mut bus), 9);
        assert_eq!(cpu.pc(), 0x5005);

        assert_eq!(cpu.step(&mut bus), 9);
        assert_eq!(cpu.pc(), 0x5000);
    }

    #[test]
    fn jsr_encodes_16bit_target_saves_return_and_toggles_interrupts() {
        let mut bus = FlatBus::new();
        // Target = 0x5A3F -> hi6 = (0x5A3F >> 10) = 0x16 -> (0x16 << 2) = 0x58; lo10 = 0x23F
        // JSRE R5, 0x5A3F: ret_sel=1 (R5 -> 0x100), int_sel=1 (E -> 0x01) => w1 = 0x159, w2 = 0x23F
        bus.load(0x5000, &[0x0004, 0x0159, 0x023F]);
        let mut cpu = Cp1610::new();
        cpu.set_pc(0x5000);

        assert_eq!(cpu.step(&mut bus), 12);
        assert_eq!(cpu.pc(), 0x5A3F);
        assert_eq!(cpu.r[5], 0x5003);
        assert!(cpu.flag_i);
        assert!(!cpu.interruptible, "JSRE is non-interruptible");
    }

    #[test]
    fn swap_and_right_shifts_set_sign_from_bit_7_and_2bit_rotates_use_c_and_o() {
        let mut bus = FlatBus::new();
        // SWAP R0, 1 (0x040); SWAP R1, 2 (0x045); SLLC R2, 2 (0x05E); RLC R3, 2 (0x057)
        // SARC R2, 2 (0x07E); RRC R3, 2 (0x077)
        bus.load(0x5000, &[0x0040, 0x0045, 0x005E, 0x0057, 0x007E, 0x0077]);
        let mut cpu = Cp1610::new();
        cpu.set_pc(0x5000);
        cpu.r[0] = 0x8001; // SWAP -> 0x0180 -> bit 7 is 1, bit 15 is 0 => S=1!
        cpu.r[1] = 0x1234; // SWAP,2 -> 0x3434 -> bit 7 is 0 => S=0!
        cpu.r[2] = 0x8000; // SLLC,2 -> 0x0000, C=1, O=0
        cpu.r[3] = 0x0001; // RLC,2 with C=1,O=0 -> 0x0006

        cpu.step(&mut bus);
        assert_eq!(cpu.r[0], 0x0180);
        assert!(cpu.flag_s, "SWAP sets S from bit 7");

        cpu.step(&mut bus);
        assert_eq!(cpu.r[1], 0x3434);
        assert!(!cpu.flag_s);

        cpu.step(&mut bus);
        assert_eq!(cpu.r[2], 0x0000);
        assert!(cpu.flag_c && !cpu.flag_o);

        cpu.step(&mut bus);
        assert_eq!(cpu.r[3], 0x0006);

        // 32-bit right shift by 2: R2:R3 = 0x0002_0000 -> SARC R2,2 (bit 0 -> C=0, bit 1 -> O=1)
        // then RRC R3,2 (old O -> bit 15, old C -> bit 14) => R3 = 0x8000
        cpu.r[2] = 0x0002;
        cpu.r[3] = 0x0000;
        cpu.step(&mut bus);
        assert!(!cpu.flag_c && cpu.flag_o);
        cpu.step(&mut bus);
        assert_eq!(cpu.r[3], 0x8000);
        assert!(!cpu.flag_s, "RRC sets S from bit 7, which is 0 for 0x8000");
    }

    #[test]
    fn gswd_and_rswd_roundtrip_all_four_flags() {
        let mut bus = FlatBus::new();
        // GSWD R0 (0x030), RSWD R1 (0x039)
        bus.load(0x5000, &[0x0030, 0x0039]);
        let mut cpu = Cp1610::new();
        cpu.set_pc(0x5000);
        cpu.flag_s = true;
        cpu.flag_z = false;
        cpu.flag_o = true;
        cpu.flag_c = true;

        cpu.step(&mut bus);
        assert_eq!(cpu.r[0], 0xB0B0);

        cpu.r[1] = 0x0050; // Z=1, C=1, S=0, O=0
        cpu.step(&mut bus);
        assert!(!cpu.flag_s && cpu.flag_z && !cpu.flag_o && cpu.flag_c);
    }

    #[test]
    fn interrupt_waits_for_interruptible_instruction_then_pushes_pc_and_jumps_to_1004() {
        let mut bus = FlatBus::new();
        // EIS (non-int), INCR R0 (int), INCR R1 (never reached before IRQ)
        bus.load(0x5000, &[0x0002, 0x0008, 0x0008]);
        bus.irq = true;
        let mut cpu = Cp1610::new();
        cpu.set_pc(0x5000);
        cpu.r[6] = 0x02F0;

        // EIS enables interrupts, but is non-interruptible so IRQ does not fire immediately after.
        cpu.step(&mut bus);
        assert!(cpu.flag_i);
        assert_eq!(bus.acked, 0);

        // Next step runs INCR R0 (interruptible), not IRQ yet.
        cpu.step(&mut bus);
        assert_eq!(cpu.r[0], 1);
        assert_eq!(bus.acked, 0);

        // Now IRQ is taken!
        assert_eq!(cpu.step(&mut bus), 12);
        assert_eq!(bus.acked, 1);
        assert_eq!(cpu.pc(), IRQ_VECTOR);
        assert_eq!(cpu.r[6], 0x02F1);
        assert_eq!(bus.mem[0x02F0], 0x5002);
    }

    #[test]
    fn stateful_roundtrip_preserves_entire_cpu_state() {
        let mut cpu = Cp1610 {
            r: [1, 2, 3, 4, 5, 6, 0x02F0, 0x5123],
            flag_s: true,
            flag_z: false,
            flag_o: true,
            flag_c: false,
            flag_i: true,
            flag_d: true,
            interruptible: true,
            halted: false,
        };
        let mut save_io = StateIo::save();
        cpu.state(&mut save_io);
        let bytes = save_io.into_bytes();
        let mut restored = Cp1610::new();
        let mut load_io = StateIo::load(bytes);
        restored.state(&mut load_io);
        assert!(load_io.failed().is_none());
        assert_eq!(restored, cpu);
    }
}
