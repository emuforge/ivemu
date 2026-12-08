//! Intellivision system bus, memory map, audio mixing, and built-in EXEC trap dispatch.
//!
//! Memory map:
//! - `$0000`–`$003F`: STIC (AY-3-8900) registers (VBlank gated)
//! - `$0040`–`$005F`: Intellicart bank-switch registers (when enabled by cartridge)
//! - `$0080`–`$0081`: Intellivoice (SPB640 FIFO / SP0256) registers
//! - `$0100`–`$01EF`: 240-byte 8-bit Scratchpad RAM
//! - `$01F0`–`$01FF`: AY-3-8914 PSG registers & hand controller I/O ports
//! - `$0200`–`$035F`: 352-word 16-bit System RAM (`$0200`–`$02EF` = 20×12 BACKTAB, `$02F0`+ = stack)
//! - `$1000`–`$1FFF`: 4K × 10-bit EXEC ROM (our built-in replacement, or developer dump)
//! - `$3000`–`$37FF`: 2K × 8-bit GROM (our original 256-card font/graphics ROM)
//! - `$3800`–`$39FF`: 512-byte 8-bit GRAM (64 custom 8×8 cards, mirrored across `$3800`–`$3FFF`)
//! - `$4800`–`$FFFF`: Cartridge ROM / RAM segments (and unmapped regions return `$FFFF`)
#![forbid(unsafe_code)]

use forge_state::{StateIo, Stateful};
use forge_ym2149::Ym2149;
use iv_cp1610::{Bus as CpuBus, Cp1610};

use crate::cartridge::Cartridge;
use crate::exec::{self, ExecPhase, ExecState};
use crate::grom::build_grom;
use crate::input::Input;
use crate::ivoice::Intellivoice;
use crate::stic::{Region, Stic};

/// Standard audio output sample rate (Hz) produced by the core.
pub const AUDIO_RATE: u32 = 48_000;

/// Full Intellivision hardware bus (everything outside the CP1610 CPU registers).
#[derive(Clone, Debug)]
pub struct Bus {
    /// Loaded game cartridge.
    pub cartridge: Cartridge,
    /// STIC video processor.
    pub stic: Stic,
    /// AY-3-8914 Programmable Sound Generator (`forge-ym2149`).
    pub psg: Ym2149,
    /// Intellivoice SPB640/SP0256 expansion.
    pub ivoice: Intellivoice,
    /// 240-byte 8-bit Scratchpad RAM (`$0100`–`$01EF`).
    pub scratch_ram: [u8; 240],
    /// 352-word 16-bit System RAM (`$0200`–`$035F`, first 240 words = BACKTAB).
    pub system_ram: [u16; 352],
    /// 512-byte 8-bit Graphics RAM (`$3800`–`$39FF`, 64 custom 8×8 cards).
    pub gram: [u8; 512],
    /// 2048-byte 8-bit Graphics ROM (`$3000`–`$37FF`, 256 8×8 cards).
    pub grom: Box<[u8; 2048]>,
    /// 4096-word 10-bit EXEC ROM (`$1000`–`$1FFF`).
    pub exec_rom: Box<[u16; 4096]>,
    /// `true` when running our built-in open-source EXEC replacement; `false` when running an
    /// external developer dump via `ivemu-dev --features firmware`.
    pub builtin_exec: bool,
    /// State of our built-in EXEC replacement.
    pub exec_state: ExecState,
    /// Current controller inputs.
    pub input: Input,
    /// Whether the STIC is currently inside its VBlank access window.
    pub in_vblank: bool,
    /// Total CPU cycles executed since reset.
    pub total_cycles: u64,
    /// Fractional CPU-cycle accumulator for 48 kHz audio sample generation.
    audio_accum: f64,
    /// Interleaved stereo `i16` samples generated during the current frame.
    audio_samples: Vec<i16>,
    /// Power-on RAM fill byte.
    ram_fill: u8,
}

impl Bus {
    /// Constructs a new Intellivision bus using our built-in EXEC and original GROM.
    #[must_use]
    pub fn new(cartridge: Cartridge, region: Region, ram_fill: u8) -> Self {
        let mut bus = Self {
            cartridge,
            stic: Stic::new(region),
            psg: Ym2149::ay38914(),
            ivoice: Intellivoice::new(),
            scratch_ram: [ram_fill; 240],
            system_ram: [u16::from(ram_fill) | (u16::from(ram_fill) << 8); 352],
            gram: [0; 512],
            grom: build_grom(),
            exec_rom: exec::build_exec_rom(),
            builtin_exec: true,
            exec_state: ExecState::default(),
            input: Input::default(),
            in_vblank: true,
            total_cycles: 0,
            audio_accum: 0.0,
            audio_samples: Vec::with_capacity(2048),
            ram_fill,
        };
        bus.reset_hardware();
        bus
    }

    /// Replaces the EXEC ROM (and optionally GROM) with developer dumps for `ivemu-dev --features
    /// firmware` boundary comparison, disabling all built-in EXEC traps.
    pub fn install_external_firmware(
        &mut self,
        exec_rom: Box<[u16; 4096]>,
        grom: Option<Box<[u8; 2048]>>,
    ) {
        self.exec_rom = exec_rom;
        if let Some(g) = grom {
            self.grom = g;
        }
        self.builtin_exec = false;
    }

    /// Resets RAM, STIC, PSG, Intellivoice, and built-in EXEC state.
    pub fn reset_hardware(&mut self) {
        self.scratch_ram.fill(self.ram_fill);
        let word_fill = u16::from(self.ram_fill) | (u16::from(self.ram_fill) << 8);
        self.system_ram.fill(word_fill);
        self.gram.fill(0);
        self.stic.reset();
        self.psg = Ym2149::ay38914();
        self.psg.write(8, 0x3F); // tones/noise disabled, ports A/B input
        self.ivoice.reset();
        self.exec_state.reset();
        self.in_vblank = true;
        self.total_cycles = 0;
        self.audio_accum = 0.0;
        self.audio_samples.clear();
    }

    /// Clears the per-frame audio buffer before running the next frame.
    pub fn clear_audio(&mut self) {
        self.audio_samples.clear();
    }

    /// Returns stereo `i16` audio samples generated during the most recent frame.
    #[must_use]
    pub fn audio_samples(&self) -> &[i16] {
        &self.audio_samples
    }

    /// Updates AY-3-8914 controller input ports from `self.input`.
    pub fn sync_input(&mut self) {
        // Port A ($01FE) = Right hand controller, Port B ($01FF) = Left hand controller.
        self.psg.set_port_a(self.input.right.to_port_byte());
        self.psg.set_port_b(self.input.left.to_port_byte());
    }

    /// Advances PSG, Intellivoice, and 48 kHz audio output by `cpu_cycles` CP1610 cycles.
    pub fn tick_audio(&mut self, cpu_cycles: u32) {
        // AY-3-8914 receives 2 clocks per CP1610 cycle (crystal/2 vs crystal/4).
        self.psg.clock_many(cpu_cycles * 2);
        self.ivoice.step(cpu_cycles);

        let cycles_per_sample = self.stic.region.cpu_hz() / f64::from(AUDIO_RATE);
        self.audio_accum += f64::from(cpu_cycles);
        while self.audio_accum >= cycles_per_sample {
            self.audio_accum -= cycles_per_sample;
            // PSG max output is 3.0 (3 channels at 1.0 each); center around 0 and mix Intellivoice.
            let psg_s = (self.psg.output() - 0.5) * 0.25;
            let voice_s = self.ivoice.output() * 0.35;
            let mixed = (psg_s + voice_s).clamp(-1.0, 1.0);
            let s16 = (mixed * 32767.0) as i16;
            self.audio_samples.push(s16);
            self.audio_samples.push(s16);
        }
    }

    /// Renders the current STIC frame from `system_ram[0..240]` (BACKTAB), `grom`, and `gram`.
    pub fn render_stic_frame(&mut self) {
        let backtab: &[u16; 240] = self.system_ram[..240].try_into().unwrap();
        self.stic.render_frame(backtab, &self.grom, &self.gram);
    }

    /// Inspects `cpu.pc()` before stepping an instruction and executes any built-in EXEC trap.
    ///
    /// Returns `Some(cycles)` if a built-in EXEC routine handled the step in Rust, or `None` if
    /// the CP1610 should execute the instruction at `cpu.pc()` natively.
    pub fn try_exec_trap(&mut self, cpu: &mut Cp1610) -> Option<u32> {
        if !self.builtin_exec {
            return None;
        }
        let pc = cpu.pc();
        if !(0x1000..=0x1FFF).contains(&pc) {
            return None;
        }
        match pc {
            // Native CP1610 ISR wrapper ($1004..$101D) and idle loops ($1FE8..$1FEE) execute on CPU!
            0x1004..=0x101D | 0x1FE8..=0x1FEA | 0x1FEC..=0x1FEE => None,

            exec::BOOT_TRAP => {
                self.exec_boot(cpu);
                Some(200)
            }
            // $1041: Re-enter EXEC header boot using the header pointer currently stored in $02F0
            // (used by multi-header cartridges such as Bump 'n' Jump and Demo carts).
            0x1041 => {
                let base = self.system_ram[0x00F0];
                let hdr_base = if base >= 0x4800 { base } else { 0x5000 };
                self.exec_boot_header(cpu, hdr_base);
                Some(200)
            }
            exec::POST_TITLE_HOOK_RETURN => {
                self.enter_title_screen(cpu);
                Some(120)
            }
            // A `$500C` bit-7 hook that adds an offset to `R5` before `JR R5` (e.g. `ADDI #3, R5;
            // JR R5`, as used by Sharp Shot and other Mattel cartridges) skips the EXEC title
            // screen and proceeds directly to `$5004` (`MAIN`).
            0x1FE1..=0x1FE6 => {
                self.enter_game_main_direct(cpu);
                Some(120)
            }
            exec::DEFAULT_ISR_TRAP => {
                self.exec_default_isr(cpu);
                Some(250)
            }
            exec::CALLBACK_RETURN => {
                // Return to EXEC main loop after a game callback finishes.
                cpu.set_pc(exec::EXEC_MAIN_LOOP);
                cpu.flag_i = true;
                cpu.interruptible = true;
                Some(12)
            }

            // ---- Publicly documented EXEC utility subroutines (Intellivision Wiki) ----
            // $108F: EXEC main idle / process-dispatch loop (games jump here with `J $108F` after
            // initialization; enable interrupts and enter our EXEC main loop).
            0x108F => {
                cpu.flag_i = true;
                cpu.set_pc(exec::EXEC_MAIN_LOOP);
                cpu.interruptible = true;
                Some(12)
            }
            // $1126: EXEC VBlank routine (VBL) — keep display enabled and run EXEC VBlank tasks.
            0x1126 => {
                self.exec_default_isr(cpu);
                Some(250)
            }
            // $14F1: EXEC object/collision tick helper (invoked via JSR R5 by Imagic games).
            0x14F1 => {
                exec::return_r5(cpu);
                Some(48)
            }
            // $1668: Sign-extend low byte of R0 to 16 bits.
            0x1668 => {
                let res = (cpu.r[0] as u8 as i8 as i16) as u16;
                cpu.r[0] = res;
                cpu.flag_s = (res & 0x8000) != 0;
                cpu.flag_z = res == 0;
                exec::return_r5(cpu);
                Some(20)
            }
            // $167D: Generate pseudo-random R0-bit integer (0 .. (1 << R0) - 1), result in R0.
            // Proven by Air Strike (R0=2), Atlantis/Commando/Deep Pockets (R0=1), B-17 Bomber (R0=8).
            0x167D => {
                let bits = cpu.r[0] & 0x0F;
                let raw = self.exec_state.next_rng();
                let res = if bits == 0 { raw } else { raw & ((1u16 << bits) - 1) };
                cpu.r[0] = res;
                cpu.flag_s = (res & 0x8000) != 0;
                cpu.flag_z = res == 0;
                exec::return_r5(cpu);
                Some(32)
            }
            // $169E: Generate pseudo-random number in 0..R0 (or 16-bit if R0 == 0), result in R0.
            0x169E => {
                let bound = cpu.r[0];
                let raw = self.exec_state.next_rng();
                let res = if bound == 0 {
                    raw
                } else {
                    ((u32::from(raw) * u32::from(bound)) >> 16) as u16
                };
                cpu.r[0] = res;
                cpu.flag_s = (res & 0x8000) != 0;
                cpu.flag_z = res == 0;
                exec::return_r5(cpu);
                Some(40)
            }
            // $16B2 / $16B4 / $16CF: EXEC MOB / object table loader into $031D..$035C. Copies
            // bidecle descriptors from ROM pointer R1 into System RAM R2 without clobbering R2.
            0x16B2 | 0x16B4 | 0x16CF => {
                let dst = cpu.r[2];
                if (0x031D..=0x035C).contains(&dst) && cpu.r[1] >= 0x4800 {
                    let count = usize::from(cpu.r[0].clamp(1, 8));
                    let mut src = cpu.r[1];
                    for i in 0..count {
                        let a = dst.wrapping_add(i as u16);
                        if a > 0x035C {
                            break;
                        }
                        let val = exec::read_bidecle(|p| self.read(p), src);
                        self.write(a, val);
                        src = src.wrapping_add(2);
                    }
                }
                exec::return_r5(cpu);
                Some(48)
            }
            // $1730 / $1731: Block copy R0 words from [R4++] to [R1++] using R5 as the destination
            // auto-increment pointer (preserving return PC on stack). Leaves R4 = src + count,
            // R5 = dst + count (used e.g. by River Raid `MOVR R5, R4; JSR R5, $1738`), R1 = last
            // copied word, R0 = 0.
            0x1730 | 0x1731 => {
                let ret_pc = cpu.r[5];
                let count = cpu.r[0];
                let mut dst = cpu.r[1];
                let mut src = cpu.r[4];
                let mut last_w = cpu.r[1];
                for _ in 0..count {
                    let w = self.read(src);
                    self.write(dst, w);
                    last_w = w;
                    src = src.wrapping_add(1);
                    dst = dst.wrapping_add(1);
                }
                cpu.r[0] = 0;
                cpu.r[1] = last_w;
                cpu.r[4] = src;
                cpu.r[5] = dst;
                cpu.flag_s = false;
                cpu.flag_z = true;
                cpu.set_pc(ret_pc);
                cpu.interruptible = true;
                Some(20 + u32::from(count) * 18)
            }
            // $1738 / $1739: Zero R0 words starting at R4 (falls into $1741 FILLMEM with R1 = 0).
            // Preserves R0 (count) so callers can loop without reloading R0; advances R4 by count.
            0x1738 | 0x1739 => {
                let count = cpu.r[0];
                let mut dst = cpu.r[4];
                for _ in 0..count {
                    self.write(dst, 0);
                    dst = dst.wrapping_add(1);
                }
                cpu.r[1] = 0;
                cpu.r[4] = dst;
                cpu.flag_s = false;
                cpu.flag_z = true;
                exec::return_r5(cpu);
                Some(20 + u32::from(count) * 16)
            }
            // $1741 / $1742: Fill R0 words starting at R4 with value in R1.
            // Preserves R0 and R1 (verified by River Raid's 12-row BACKTAB clear loop at $5221);
            // advances R4 by count.
            0x1741 | 0x1742 => {
                let count = cpu.r[0];
                let val = cpu.r[1];
                let mut dst = cpu.r[4];
                for _ in 0..count {
                    self.write(dst, val);
                    dst = dst.wrapping_add(1);
                }
                cpu.r[4] = dst;
                cpu.flag_s = false;
                cpu.flag_z = true;
                exec::return_r5(cpu);
                Some(20 + u32::from(count) * 16)
            }
            // $17C1: Push registers R1..R4 onto the R6 stack.
            0x17C1 => {
                for r in 1..=4 {
                    let sp = cpu.r[6];
                    self.write(sp, cpu.r[r]);
                    cpu.r[6] = sp.wrapping_add(1);
                }
                exec::return_r5(cpu);
                Some(44)
            }
            // $1838 / $1844 / $1A62: EXEC timer / process scheduler registration. R1 points to a
            // bidecle callback entry in the cartridge process table; R0 gives the tick delay.
            0x1838 | 0x1844 | 0x1A62 => {
                let ptr = cpu.r[1];
                if ptr >= 0x4800 {
                    let cb = exec::read_bidecle(|p| self.read(p), ptr);
                    if cb >= 0x4800 && self.cartridge.is_mapped(cb) {
                        let delay = (cpu.r[0] & 0x00FF).max(1);
                        self.exec_state.schedule_timer(cb, delay);
                    }
                }
                exec::return_r5(cpu);
                Some(36)
            }
            // $1867: Write NUL-terminated string at R1 to BACKTAB R4 with attribute word R3.
            0x1867 => {
                self.exec_print_string_ptr(cpu);
                exec::return_r5(cpu);
                Some(80)
            }
            // $187B: Write inline NUL-terminated string immediately following JSR R5 to BACKTAB R4
            // with attribute word R3, advancing R5 past the NUL terminator before returning.
            0x187B => {
                self.exec_print_string_inline(cpu);
                exec::return_r5(cpu);
                Some(80)
            }
            // $189E: Print decimal number R0 as R1 zero-padded digits with attribute R3 at
            // BACKTAB R4 (advancing R4 past the field). Proven by BurgerTime, MLB, and MTE 201.
            0x189E => {
                self.exec_print_number(cpu, true);
                exec::return_r5(cpu);
                Some(120)
            }
            // $18C5: Print decimal number R0 as R1 space-padded digits with attribute R3 at
            // BACKTAB R4 (leaving R4 at the beginning of the written field).
            0x18C5 => {
                self.exec_print_number(cpu, false);
                exec::return_r5(cpu);
                Some(120)
            }
            // $18FF / $1910: Get R0-digit number (1..=4) from keypad, echo to BACKTAB R1 with
            // attribute in R2 ($1910) or R3 ($18FF), returning value in R0.
            0x18FF | 0x1910 => {
                let attr = if pc == 0x1910 { cpu.r[2] } else { cpu.r[3] };
                let digits = usize::from(cpu.r[0].clamp(1, 4));
                let dst = cpu.r[1];
                let val = self.decode_keypad_digit().unwrap_or(1);
                if (0x0200..=0x02EF).contains(&dst) {
                    let card = 16 + (val % 10);
                    self.write(dst, (card << 3) | (attr & !0x07F8));
                    for i in 1..digits {
                        let a = dst.wrapping_add(i as u16);
                        if a <= 0x02EF {
                            self.write(a, attr & !0x07F8);
                        }
                    }
                }
                cpu.r[0] = val;
                cpu.flag_s = false;
                cpu.flag_z = val == 0;
                exec::return_r5(cpu);
                Some(64)
            }
            // $1A83: Silence PSG sound channels (clear volumes R11..R13, disable tones/noise).
            0x1A83 => {
                self.psg.write(8, 0x3F);
                self.psg.write(11, 0);
                self.psg.write(12, 0);
                self.psg.write(13, 0);
                exec::return_r5(cpu);
                Some(36)
            }
            // $1AAD / $1ABD: EXEC sound queue / per-frame sound update (invoked via JSR R5).
            0x1AAD | 0x1ABD => {
                exec::return_r5(cpu);
                Some(40)
            }
            // $1B95 / $1BBB / $1BBE / $1BBF: EXEC sound-effect / music routines where R5 points to
            // inline sound/music data and the return PC sits on the R6 stack (`PULR R7`). Proven
            // by Frogger, Q*bert, Lock 'N' Chase, Loco-Motion, Dracula, Bomb Squad, Body Slam!,
            // Spiker!, Turbo.
            0x1B95 | 0x1BBB | 0x1BBE | 0x1BBF => {
                cpu.r[6] = cpu.r[6].wrapping_sub(1);
                cpu.r[7] = self.read(cpu.r[6]);
                cpu.interruptible = true;
                Some(48)
            }
            // $1F35: EXEC helper invoked with `JSRD R4, $1F35` (INTV Corp Super Pro engine);
            // returns via `JR R4`.
            0x1F35 => {
                cpu.set_pc(cpu.r[4]);
                cpu.interruptible = true;
                Some(48)
            }
            // $1DDC: Multiply R0 * R1 -> R2.
            0x1DDC => {
                let prod = cpu.r[0].wrapping_mul(cpu.r[1]);
                cpu.r[2] = prod;
                cpu.flag_s = (prod & 0x8000) != 0;
                cpu.flag_z = prod == 0;
                exec::return_r5(cpu);
                Some(120)
            }
            // $1DF8 / $1DFB: Unsigned divide R1 / R2 -> quotient in R0, remainder in R1.
            0x1DF8 | 0x1DFB => {
                let dividend = cpu.r[1];
                let divisor = cpu.r[2];
                if let Some(q) = dividend.checked_div(divisor) {
                    cpu.r[0] = q;
                    cpu.r[1] = dividend % divisor;
                } else {
                    cpu.r[0] = 0xFFFF;
                    cpu.r[1] = dividend;
                }
                cpu.flag_s = (cpu.r[0] & 0x8000) != 0;
                cpu.flag_z = cpu.r[0] == 0;
                exec::return_r5(cpu);
                Some(160)
            }
            // $1EBD / $1ED5: EXEC buzzer / cheer sound effect stubs (`JR R5`).
            0x1EBD | 0x1ED5 => {
                exec::return_r5(cpu);
                Some(32)
            }
            // Any other call into EXEC ROM: record for diagnostics and return safely via R5.
            other => {
                self.exec_state.note_unhandled(other);
                exec::return_r5(cpu);
                Some(16)
            }
        }
    }

    /// Boot sequence at `$1000`: clears RAM, initializes stack/PSG/STIC, checks `$4800`, parses
    /// the `$5000` header, and dispatches either a `$500C` bit-7 hook or our title screen.
    fn exec_boot(&mut self, cpu: &mut Cp1610) {
        self.scratch_ram.fill(0);
        self.system_ram.fill(0);
        self.gram.fill(0);
        self.stic.reset();
        self.psg.write(8, 0x3F);

        // $02F0 holds the active cartridge header address ($5000); CP1610 stack starts at $02F1.
        self.system_ram[0x00F0] = 0x5000;
        cpu.r[6] = 0x02F1;
        // Install default EXEC VBlank ISR at $0100/$0101.
        self.scratch_ram[0] = (exec::DEFAULT_ISR_TRAP & 0xFF) as u8;
        self.scratch_ram[1] = (exec::DEFAULT_ISR_TRAP >> 8) as u8;

        // Check early direct-boot hooks at $4800 and $7000 if mapped by the cartridge (e.g.
        // Atarisoft titles and ECS-style direct-boot cartridges start with `DIS` at $7000).
        if let Some(w4800) = self.cartridge.read(0x4800)
            && w4800 != 0xFFFF
            && w4800 != 0x0000
        {
            self.exec_state.phase = ExecPhase::RunningGame;
            self.write(cpu.r[6], exec::POST_TITLE_HOOK_RETURN);
            cpu.r[6] = cpu.r[6].wrapping_add(1);
            cpu.r[5] = exec::POST_TITLE_HOOK_RETURN;
            cpu.set_pc(0x4800);
            cpu.flag_i = false;
            cpu.interruptible = true;
            return;
        }
        if let Some(w7000) = self.cartridge.read(0x7000)
            && (w7000 & 0x03FF) == 0x0003
            && (self.cartridge.read(0x7001).unwrap_or(0) & 0x03FF) != 0x0003
        {
            self.exec_state.phase = ExecPhase::RunningGame;
            cpu.r[5] = exec::EXEC_MAIN_LOOP;
            cpu.set_pc(0x7000);
            cpu.flag_i = false;
            cpu.interruptible = true;
            return;
        }

        self.exec_boot_header(cpu, 0x5000);
    }

    /// Parses a cartridge header at `hdr_base`, applies STIC color defaults, and enters either
    /// its `$500C` bit-7 post-title hook or our clean built-in title screen.
    fn exec_boot_header(&mut self, cpu: &mut Cp1610, hdr_base: u16) {
        let hdr = exec::parse_header_at(|a| self.read(a), hdr_base);
        self.exec_state.header = hdr;

        // Apply header STIC border and Color Stack defaults. Real EXEC boots in Color Stack mode
        // (`read($0021)`); games that want Foreground/Background mode write `$0021` themselves.
        self.stic.write(0x2C, hdr.border_ctrl & 0x0F, true);
        let _ = self.stic.read(0x21, true);
        for (i, &c) in hdr.color_stack.iter().enumerate() {
            self.stic.write(0x28 + i as u16, u16::from(c), true);
        }

        // If $500C bit 7 is set, call the code immediately following the NUL-terminated title
        // string. Real EXEC has interrupts enabled (I=true) when entering this hook, so games
        // that install a custom ISR without an explicit EIS begin receiving VBlank interrupts.
        if (hdr.flags & 0x0080) != 0 && hdr.title_ptr >= 0x4800 {
            let (_year, _title, after_nul) =
                exec::read_title_string(|a| self.read(a), hdr.title_ptr);
            if self.cartridge.is_mapped(after_nul) {
                self.exec_state.phase = ExecPhase::PostTitleHook;
                self.write(cpu.r[6], exec::POST_TITLE_HOOK_RETURN);
                cpu.r[6] = cpu.r[6].wrapping_add(1);
                cpu.r[5] = exec::POST_TITLE_HOOK_RETURN;
                cpu.set_pc(after_nul);
                cpu.flag_i = true;
                cpu.interruptible = true;
                return;
            }
        }

        self.enter_title_screen(cpu);
    }

    /// Launches the cartridge's `$5004` `MAIN` entry directly (used when a `$500C` bit-7 hook
    /// skips the EXEC title screen via `ADDI #3, R5; JR R5`).
    fn enter_game_main_direct(&mut self, cpu: &mut Cp1610) {
        let start = self.exec_state.header.program_start;
        if start >= 0x4800 && self.cartridge.is_mapped(start) {
            self.exec_state.phase = ExecPhase::RunningGame;
            self.exec_state.active_display = true;
            for cell in &mut self.system_ram[..240] {
                *cell = 0;
            }
            let hdr = self.exec_state.header;
            self.stic.write(0x2C, hdr.border_ctrl & 0x0F, true);
            let _ = self.stic.read(0x21, true);
            for (i, &c) in hdr.color_stack.iter().enumerate() {
                self.stic.write(0x28 + i as u16, u16::from(c), true);
            }
            self.stic.write(0x20, 0, true);
            self.write(cpu.r[6], exec::EXEC_MAIN_LOOP);
            cpu.r[6] = cpu.r[6].wrapping_add(1);
            cpu.r[5] = exec::EXEC_MAIN_LOOP;
            cpu.set_pc(start);
            cpu.flag_i = true;
            cpu.interruptible = true;
        } else {
            self.enter_title_screen(cpu);
        }
    }

    /// Renders our clean built-in title screen (using the cartridge's title string and year, with
    /// no console-maker branding) and enters the title wait loop. If a `$500C` bit-7 post-title
    /// hook already rendered a custom title screen into BACKTAB, preserve it.
    fn enter_title_screen(&mut self, cpu: &mut Cp1610) {
        let came_from_hook = self.exec_state.phase == ExecPhase::PostTitleHook;
        let hook_drew_backtab =
            came_from_hook && self.system_ram[..240].iter().any(|&w| (w & 0x3FFF) != 0);

        self.exec_state.phase = ExecPhase::TitleScreen;
        self.exec_state.title_frames = 0;
        self.exec_state.active_display = true;

        if !hook_drew_backtab {
            // Set clean Color Stack mode: dark blue background, white text.
            let _ = self.stic.read(0x21, true);
            self.stic.write(0x28, 1, true); // Blue
            self.stic.write(0x29, 0, true);
            self.stic.write(0x2A, 0, true);
            self.stic.write(0x2B, 0, true);
            self.stic.write(0x2C, 1, true); // Blue border
            self.stic.write(0x20, 0, true); // Enable display

            // Clear BACKTAB to space (card 0, white fg).
            for cell in &mut self.system_ram[..240] {
                *cell = 0x0007;
            }

            let title_ptr = self.exec_state.header.title_ptr;
            let (year, title, _) = if title_ptr >= 0x4800 {
                exec::read_title_string(|a| self.read(a), title_ptr)
            } else {
                (1979, String::from("INTELLIVISION"), 0)
            };

            let display_title = if title.trim().is_empty() { "CARTRIDGE" } else { title.trim() };
            self.draw_backtab_text(4, display_title, 7); // White
            let year_line = format!("{year}");
            self.draw_backtab_text(6, &year_line, 6); // Yellow
            self.draw_backtab_text(9, "PRESS ANY KEY", 3); // Tan
        } else {
            self.stic.write(0x20, 0, true); // Keep custom title screen enabled
        }

        self.system_ram[0x00F0] = 0x5000;
        cpu.r[6] = 0x02F1;
        cpu.flag_i = true;
        cpu.set_pc(exec::TITLE_IDLE_LOOP);
        cpu.interruptible = true;
    }

    /// Writes a centered ASCII string onto BACKTAB `row` (`0..12`) in Color Stack mode.
    fn draw_backtab_text(&mut self, row: usize, text: &str, fg_color: u16) {
        if row >= 12 {
            return;
        }
        let clipped: Vec<u8> = text.bytes().take(20).collect();
        let start_col = (20usize.saturating_sub(clipped.len())) / 2;
        let color_bits = (fg_color & 0x07) | ((fg_color & 0x08) << 9);
        for (i, &b) in clipped.iter().enumerate() {
            let card = u16::from(b.saturating_sub(0x20).min(95));
            self.system_ram[row * 20 + start_col + i] = (card << 3) | color_bits;
        }
    }

    /// Default EXEC VBlank ISR (`$1026`), called via `$1004` when the game hasn't installed its own
    /// `$0100`/`$0101` ISR vector.
    fn exec_default_isr(&mut self, cpu: &mut Cp1610) {
        self.exec_state.frame_count = self.exec_state.frame_count.wrapping_add(1);
        self.exec_state.sub_tick = (self.exec_state.sub_tick + 1) % 3;

        // Keep STIC display enabled during VBlank while EXEC owns the screen.
        if self.exec_state.active_display {
            self.stic.write(0x20, 0, true);
        }

        let left = self.input.left.to_port_byte();
        let right = self.input.right.to_port_byte();
        let prev_left = self.exec_state.prev_left;
        let prev_right = self.exec_state.prev_right;
        let any_press =
            (left != 0xFF && left != prev_left) || (right != 0xFF && right != prev_right);
        self.exec_state.prev_left = left;
        self.exec_state.prev_right = right;

        match self.exec_state.phase {
            ExecPhase::TitleScreen => {
                self.exec_state.title_frames += 1;
                // Advance to cartridge MAIN ($5004) on any button/disc/keypad press (after 10
                // frames settle) or automatically if program_start is valid and a key is pressed.
                if any_press && self.exec_state.title_frames >= 10 {
                    let start = self.exec_state.header.program_start;
                    if start >= 0x4800 && self.cartridge.is_mapped(start) {
                        self.exec_state.phase = ExecPhase::RunningGame;
                        // Clear screen and apply cartridge header display settings.
                        for cell in &mut self.system_ram[..240] {
                            *cell = 0;
                        }
                        let hdr = self.exec_state.header;
                        self.stic.write(0x2C, hdr.border_ctrl & 0x0F, true);
                        let _ = self.stic.read(0x21, true);
                        for (i, &c) in hdr.color_stack.iter().enumerate() {
                            self.stic.write(0x28 + i as u16, u16::from(c), true);
                        }
                        // Rewrite the return frame on the R6 stack so $1014 returns into the game's
                        // MAIN with R5 = EXEC_MAIN_LOOP and EXEC_MAIN_LOOP pushed underneath, so
                        // whether MAIN ends with `JR R5` or `PULR R7` it enters EXEC_MAIN_LOOP.
                        // Stack layout at $1026: [sp-8]=PC, [sp-7]=R0, [sp-6]=SW, [sp-5..sp-1]=R1..R5
                        let sp = cpu.r[6];
                        self.write(sp.wrapping_sub(8), exec::EXEC_MAIN_LOOP);
                        // Shift saved frame up 1 word (from top down so nothing is clobbered) so
                        // EXEC_MAIN_LOOP sits beneath MAIN's return.
                        for offset in 1..=7u16 {
                            let v = self.read(sp.wrapping_sub(offset));
                            self.write(sp.wrapping_sub(offset).wrapping_add(1), v);
                        }
                        self.write(sp.wrapping_sub(7), start);
                        // Set saved R5 (now at sp) to EXEC_MAIN_LOOP.
                        self.write(sp, exec::EXEC_MAIN_LOOP);
                        cpu.r[6] = sp.wrapping_add(1);
                    }
                }
            }
            ExecPhase::RunningGame => {
                // Keep EXEC RNG seed ($035E) and scratchpad tick updated.
                let rng = self.exec_state.next_rng();
                self.system_ram[0x015E] = rng;
                // If the CPU was idling in EXEC_MAIN_LOOP, dispatch a $035D hand-controller
                // callback or an expired EXEC timer callback cleanly via the ISR return frame.
                let sp = cpu.r[6];
                let saved_pc = self.read(sp.wrapping_sub(8));
                if (exec::EXEC_MAIN_LOOP..=exec::EXEC_MAIN_LOOP + 2).contains(&saved_pc) {
                    let mut dispatched: Option<(u16, u16, u16)> = None;
                    let table = self.system_ram[0x015D];
                    if table >= 0x4800 && self.cartridge.is_mapped(table) {
                        // Dispatch on newly pressed keypad key (slot +2), action button (slot +4),
                        // or disc direction (slot +0), or on release after title-screen entry.
                        let left_edge = left != 0xFF && left != prev_left;
                        let right_edge = right != 0xFF && right != prev_right;
                        let release_edge = (left == 0xFF && prev_left != 0xFF)
                            || (right == 0xFF && prev_right != 0xFF);
                        if left_edge || right_edge {
                            let (ctrl, player) = if left_edge {
                                (self.input.left, 0u16)
                            } else {
                                (self.input.right, 1u16)
                            };
                            if let Some(key) = Self::decode_controller_key(ctrl.keypad) {
                                let cb =
                                    exec::read_bidecle(|a| self.read(a), table.wrapping_add(2));
                                if cb >= 0x4800 && self.cartridge.is_mapped(cb) {
                                    dispatched = Some((cb, key, player));
                                }
                            } else if ctrl.action_top || ctrl.action_left || ctrl.action_right {
                                let btn = if ctrl.action_top {
                                    1
                                } else if ctrl.action_left {
                                    2
                                } else {
                                    3
                                };
                                let cb =
                                    exec::read_bidecle(|a| self.read(a), table.wrapping_add(4));
                                if cb >= 0x4800 && self.cartridge.is_mapped(cb) {
                                    dispatched = Some((cb, btn, player));
                                } else {
                                    // Many menu-only tables (e.g. Frogger) register only slot +2
                                    // and expect an initial trigger to display their prompt.
                                    let cb2 =
                                        exec::read_bidecle(|a| self.read(a), table.wrapping_add(2));
                                    if cb2 >= 0x4800 && self.cartridge.is_mapped(cb2) {
                                        dispatched = Some((cb2, 11, player));
                                    }
                                }
                            } else if ctrl.disc != crate::input::Disc::Neutral {
                                let cb = exec::read_bidecle(|a| self.read(a), table);
                                if cb >= 0x4800 && self.cartridge.is_mapped(cb) {
                                    dispatched = Some((cb, u16::from(ctrl.disc.mask()), player));
                                }
                            }
                        } else if release_edge && self.system_ram[..240].iter().all(|&w| w == 0) {
                            // First release after leaving title screen onto an empty menu screen:
                            // trigger the menu keypad callback (slot +2) so prompts appear immediately.
                            let cb2 = exec::read_bidecle(|a| self.read(a), table.wrapping_add(2));
                            if cb2 >= 0x4800 && self.cartridge.is_mapped(cb2) {
                                dispatched = Some((cb2, 11, 0));
                            }
                        }
                    }
                    if dispatched.is_none()
                        && let Some(cb) = self.exec_state.tick_timers()
                    {
                        dispatched = Some((cb, 0, 0));
                    }
                    if let Some((cb, arg_r0, arg_r2)) = dispatched {
                        // Rewrite the ISR return frame in place (no stack growth):
                        // [sp-8]=PC, [sp-7]=R0, [sp-6]=SW, [sp-5]=R1, [sp-4]=R2, ..., [sp-1]=R5.
                        // Callbacks return via `JR R5` or `PSHR R5; ...; PULR R7`, both landing
                        // back in EXEC_MAIN_LOOP.
                        self.write(sp.wrapping_sub(8), cb);
                        self.write(sp.wrapping_sub(7), arg_r0);
                        self.write(sp.wrapping_sub(5), arg_r0);
                        self.write(sp.wrapping_sub(4), arg_r2);
                        self.write(sp.wrapping_sub(1), exec::EXEC_MAIN_LOOP);
                    }
                }
            }
            ExecPhase::Boot | ExecPhase::PostTitleHook => {}
        }

        // Return to $1014 (which is in R5).
        exec::return_r5(cpu);
    }

    /// Writes a NUL-terminated ASCII string at `R1` to BACKTAB starting at `R4` with attribute
    /// word `R3` (`$1867`).
    fn exec_print_string_ptr(&mut self, cpu: &mut Cp1610) {
        let attr = cpu.r[3];
        let mut src = cpu.r[1];
        let mut dst = cpu.r[4];
        for _ in 0..80 {
            let ch = self.read(src) & 0x00FF;
            src = src.wrapping_add(1);
            if ch == 0 {
                break;
            }
            let card = ch.saturating_sub(0x20).min(95);
            self.write(dst, (card << 3) | (attr & !0x07F8));
            dst = dst.wrapping_add(1);
        }
        cpu.r[1] = src;
        cpu.r[4] = dst;
    }

    /// Writes an inline NUL-terminated ASCII string starting at `R5` to BACKTAB starting at `R4`
    /// with attribute word `R3`, leaving `R5` pointing right after the NUL terminator (`$187B`).
    fn exec_print_string_inline(&mut self, cpu: &mut Cp1610) {
        let attr = cpu.r[3];
        let mut src = cpu.r[5];
        let mut dst = cpu.r[4];
        for _ in 0..80 {
            let ch = self.read(src) & 0x00FF;
            src = src.wrapping_add(1);
            if ch == 0 {
                break;
            }
            let card = ch.saturating_sub(0x20).min(95);
            self.write(dst, (card << 3) | (attr & !0x07F8));
            dst = dst.wrapping_add(1);
        }
        cpu.r[5] = src;
        cpu.r[4] = dst;
    }

    /// Prints unsigned integer `R0` as `R1` decimal digits (1..=5) at BACKTAB `R4` with attribute
    /// word `R3`. If `zero_pad` is `false` (`$18C5`), leading zeros become spaces and `R4` stays
    /// at the beginning of the field.
    fn exec_print_number(&mut self, cpu: &mut Cp1610, zero_pad: bool) {
        let val = cpu.r[0];
        let digits = usize::from(cpu.r[1].clamp(1, 5));
        let attr = cpu.r[3];
        let start = cpu.r[4];
        let mut buf = [0u16; 5];
        let mut n = val;
        for slot in buf.iter_mut().take(digits).rev() {
            *slot = n % 10;
            n /= 10;
        }
        let mut leading = !zero_pad;
        for (i, &d) in buf.iter().take(digits).enumerate() {
            let card = if leading && d == 0 && i + 1 < digits {
                0u16 // space
            } else {
                leading = false;
                16 + d // GROM '0' is card 16
            };
            self.write(start.wrapping_add(i as u16), (card << 3) | (attr & !0x07F8));
        }
        if zero_pad {
            cpu.r[4] = start.wrapping_add(digits as u16);
        }
    }

    /// Decodes a single keypad key (`1..=9`, `0`, `10` = Clear, `11` = Enter) from a keypad bitmask.
    fn decode_controller_key(kp: u16) -> Option<u16> {
        for d in 0..9u16 {
            if (kp & (1 << d)) != 0 {
                return Some(d + 1);
            }
        }
        if (kp & (1 << 10)) != 0 {
            return Some(0);
        }
        if (kp & (1 << 9)) != 0 {
            return Some(10); // Clear
        }
        if (kp & (1 << 11)) != 0 {
            return Some(11); // Enter
        }
        None
    }

    /// Decodes a single keypad digit (`0..=9`) currently pressed on either hand controller.
    fn decode_keypad_digit(&self) -> Option<u16> {
        let kp = self.input.left.keypad | self.input.right.keypad;
        for d in 0..9u16 {
            if (kp & (1 << d)) != 0 {
                return Some(d + 1);
            }
        }
        if (kp & (1 << 10)) != 0 {
            return Some(0);
        }
        None
    }
}

impl CpuBus for Bus {
    fn read(&mut self, addr: u16) -> u16 {
        let video_ok = self.in_vblank || !self.stic.is_display_active();
        match addr {
            0x0000..=0x003F => self.stic.read(addr, video_ok),
            0x0080..=0x0081 => self.ivoice.read(addr).unwrap_or(0xFFFF),
            0x0100..=0x01EF => u16::from(self.scratch_ram[usize::from(addr - 0x0100)]),
            0x01F0..=0x01FF => u16::from(self.psg.read((addr & 0x000F) as u8)),
            0x0200..=0x035F => self.system_ram[usize::from(addr - 0x0200)],
            0x1000..=0x1FFF => self.exec_rom[usize::from(addr - 0x1000)] & 0x03FF,
            0x3000..=0x37FF => {
                if video_ok {
                    u16::from(self.grom[usize::from(addr - 0x3000)])
                } else {
                    0xFFFF
                }
            }
            0x3800..=0x3FFF => {
                if video_ok {
                    u16::from(self.gram[usize::from(addr & 0x01FF)])
                } else {
                    0xFFFF
                }
            }
            _ => self.cartridge.read(addr).unwrap_or(0xFFFF),
        }
    }

    fn write(&mut self, addr: u16, value: u16) {
        let video_ok = self.in_vblank || !self.stic.is_display_active();
        match addr {
            0x0000..=0x003F => self.stic.write(addr, value, video_ok),
            0x0040..=0x005F => self.cartridge.write(addr, value),
            0x0080..=0x0081 => self.ivoice.write(addr, value),
            0x0100..=0x01EF => {
                self.scratch_ram[usize::from(addr - 0x0100)] = (value & 0x00FF) as u8;
            }
            0x01F0..=0x01FF => self.psg.write((addr & 0x000F) as u8, (value & 0x00FF) as u8),
            0x0200..=0x035F => self.system_ram[usize::from(addr - 0x0200)] = value,
            0x3800..=0x3FFF => {
                if video_ok {
                    self.gram[usize::from(addr & 0x01FF)] = (value & 0x00FF) as u8;
                }
            }
            _ => self.cartridge.write(addr, value),
        }
    }

    fn irq_pending(&self) -> bool {
        self.stic.irq_pending
    }

    fn ack_irq(&mut self) {
        self.stic.irq_pending = false;
    }
}

impl Stateful for Bus {
    fn state(&mut self, io: &mut StateIo) {
        self.cartridge.state(io);
        self.stic.state(io);
        self.psg.state(io);
        self.ivoice.state(io);
        self.scratch_ram.state(io);
        self.system_ram.state(io);
        self.gram.state(io);
        self.exec_state.state(io);
        self.input.state(io);
        self.in_vblank.state(io);
        self.total_cycles.state(io);
        self.audio_accum.state(io);
    }
}
