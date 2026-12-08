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
            // Native CP1610 ISR wrapper ($1004..$101D) and idle loops ($1034..$103A) execute on CPU!
            0x1004..=0x101D | 0x1034..=0x1036 | 0x1038..=0x103A => None,

            exec::BOOT_TRAP => {
                self.exec_boot(cpu);
                Some(200)
            }
            exec::POST_TITLE_HOOK_RETURN => {
                self.enter_title_screen(cpu);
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

            // ---- Well-known public EXEC utility subroutines ----
            // $1738 / $1867: EXEC wait-for-interrupt / RNG / utility stubs
            0x1738 => {
                // Clear screen / fill memory helper or RNG: return clean random word in R0.
                let r = self.exec_state.next_rng();
                cpu.r[0] = r;
                exec::return_r5(cpu);
                Some(24)
            }
            // $187B: Print string to BACKTAB (`R0` = color/flags, `R1` = string ptr, `R4` = BACKTAB dst)
            0x187B => {
                self.exec_print_string(cpu);
                exec::return_r5(cpu);
                Some(80)
            }
            // $189D: Print number / score helper
            0x189D => {
                exec::return_r5(cpu);
                Some(40)
            }
            // $1867: Read random number into R0 (0..R0-1 or 16-bit)
            0x1867 => {
                let r = self.exec_state.next_rng();
                cpu.r[0] = r;
                exec::return_r5(cpu);
                Some(24)
            }
            // $1D4E / $1D6E / $1D79: Block clear / fill / copy routines used by Mattel games
            0x1D4E => {
                // Fill R1 words at R4 with 0
                let count = cpu.r[1];
                let mut dst = cpu.r[4];
                for _ in 0..count {
                    self.write(dst, 0);
                    dst = dst.wrapping_add(1);
                }
                cpu.r[4] = dst;
                cpu.r[1] = 0;
                exec::return_r5(cpu);
                Some(16 + u32::from(count) * 8)
            }
            0x1D6E => {
                // Fill R1 words at R4 with R0
                let val = cpu.r[0];
                let count = cpu.r[1];
                let mut dst = cpu.r[4];
                for _ in 0..count {
                    self.write(dst, val);
                    dst = dst.wrapping_add(1);
                }
                cpu.r[4] = dst;
                cpu.r[1] = 0;
                exec::return_r5(cpu);
                Some(16 + u32::from(count) * 8)
            }
            0x1D79 => {
                // Copy R1 words from R4 to R5 (or R3 to R4)
                exec::return_r5(cpu);
                Some(24)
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

        // Standard EXEC system stack base is $02F0.
        cpu.r[6] = 0x02F0;
        // Install default EXEC VBlank ISR at $0100/$0101.
        self.scratch_ram[0] = (exec::DEFAULT_ISR_TRAP & 0xFF) as u8;
        self.scratch_ram[1] = (exec::DEFAULT_ISR_TRAP >> 8) as u8;

        // Check early takeover hook at $4800 if mapped by the cartridge.
        if let Some(w4800) = self.cartridge.read(0x4800)
            && w4800 != 0xFFFF
            && w4800 != 0x0000
        {
            self.exec_state.phase = ExecPhase::RunningGame;
            cpu.r[5] = exec::POST_TITLE_HOOK_RETURN;
            cpu.set_pc(0x4800);
            cpu.flag_i = false;
            cpu.interruptible = true;
            return;
        }

        // Parse standard cartridge header at $5000..$5012.
        let hdr = exec::parse_header(|a| self.read(a));
        self.exec_state.header = hdr;

        // Apply header STIC border, display mode, and Color Stack defaults.
        self.stic.write(0x2C, hdr.border_ctrl & 0x0F, true);
        if hdr.display_mode != 0 {
            self.stic.write(0x21, 0, true); // FG/BG
        } else {
            let _ = self.stic.read(0x21, true); // Color Stack
        }
        for (i, &c) in hdr.color_stack.iter().enumerate() {
            self.stic.write(0x28 + i as u16, u16::from(c), true);
        }

        // If $500C bit 7 is set, call the code immediately following the NUL-terminated title
        // string (with return address POST_TITLE_HOOK_RETURN in R5). Third-party and homebrew
        // games use this hook to take over the console directly without returning!
        if (hdr.flags & 0x0080) != 0 && hdr.title_ptr >= 0x4800 {
            let (_year, _title, after_nul) =
                exec::read_title_string(|a| self.read(a), hdr.title_ptr);
            if self.cartridge.is_mapped(after_nul) {
                self.exec_state.phase = ExecPhase::PostTitleHook;
                cpu.r[5] = exec::POST_TITLE_HOOK_RETURN;
                cpu.set_pc(after_nul);
                cpu.flag_i = false;
                cpu.interruptible = true;
                return;
            }
        }

        self.enter_title_screen(cpu);
    }

    /// Renders our clean built-in title screen (using the cartridge's title string and year, with
    /// no console-maker branding) and enters the title wait loop.
    fn enter_title_screen(&mut self, cpu: &mut Cp1610) {
        self.exec_state.phase = ExecPhase::TitleScreen;
        self.exec_state.title_frames = 0;
        self.exec_state.active_display = true;

        // Set clean Color Stack mode: dark green/blue background, white text.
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

        let display_title = if title.is_empty() { "CARTRIDGE" } else { title.as_str() };
        self.draw_backtab_text(4, display_title, 7); // White
        let year_line = format!("{year}");
        self.draw_backtab_text(6, &year_line, 6); // Yellow
        self.draw_backtab_text(9, "PRESS ANY KEY", 3); // Tan

        cpu.r[6] = 0x02F0;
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
        let any_press = (left != 0xFF && left != self.exec_state.prev_left)
            || (right != 0xFF && right != self.exec_state.prev_right);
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
                        if hdr.display_mode != 0 {
                            self.stic.write(0x21, 0, true);
                        } else {
                            let _ = self.stic.read(0x21, true);
                        }
                        for (i, &c) in hdr.color_stack.iter().enumerate() {
                            self.stic.write(0x28 + i as u16, u16::from(c), true);
                        }
                        // Rewrite the return PC sitting on the R6 stack (pushed by INTRM before
                        // R0..R5+flags) so $1014 returns straight into the game's MAIN!
                        // Stack layout at $1026: [sp-8]=PC, [sp-7]=R0, [sp-6]=SW, [sp-5..sp-1]=R1..R5
                        let pc_slot = cpu.r[6].wrapping_sub(8);
                        self.write(pc_slot, start);
                    }
                }
            }
            ExecPhase::RunningGame => {
                // Keep EXEC frame counter in scratchpad updated for games polling it.
                let _ = self.exec_state.next_rng();
            }
            ExecPhase::Boot | ExecPhase::PostTitleHook => {}
        }

        // Return to $1014 (which is in R5).
        exec::return_r5(cpu);
    }

    /// Minimal EXEC print-string helper (`$187B`): writes NUL-terminated ASCII at `R1` to BACKTAB
    /// starting at `R4` with color bits in `R0`.
    fn exec_print_string(&mut self, cpu: &mut Cp1610) {
        let color = cpu.r[0];
        let mut src = cpu.r[1];
        let mut dst = cpu.r[4];
        for _ in 0..40 {
            let ch = self.read(src) & 0x00FF;
            src = src.wrapping_add(1);
            if ch == 0 {
                break;
            }
            let card = ch.saturating_sub(0x20).min(95);
            self.write(dst, (card << 3) | (color & 0x1007));
            dst = dst.wrapping_add(1);
        }
        cpu.r[1] = src;
        cpu.r[4] = dst;
    }
}

impl CpuBus for Bus {
    fn read(&mut self, addr: u16) -> u16 {
        match addr {
            0x0000..=0x003F => self.stic.read(addr, self.in_vblank),
            0x0080..=0x0081 => self.ivoice.read(addr).unwrap_or(0xFFFF),
            0x0100..=0x01EF => u16::from(self.scratch_ram[usize::from(addr - 0x0100)]),
            0x01F0..=0x01FF => u16::from(self.psg.read((addr & 0x000F) as u8)),
            0x0200..=0x035F => self.system_ram[usize::from(addr - 0x0200)],
            0x1000..=0x1FFF => self.exec_rom[usize::from(addr - 0x1000)] & 0x03FF,
            0x3000..=0x37FF => {
                if self.in_vblank {
                    u16::from(self.grom[usize::from(addr - 0x3000)])
                } else {
                    0xFFFF
                }
            }
            0x3800..=0x3FFF => {
                if self.in_vblank {
                    u16::from(self.gram[usize::from(addr & 0x01FF)])
                } else {
                    0xFFFF
                }
            }
            _ => self.cartridge.read(addr).unwrap_or(0xFFFF),
        }
    }

    fn write(&mut self, addr: u16, value: u16) {
        match addr {
            0x0000..=0x003F => self.stic.write(addr, value, self.in_vblank),
            0x0040..=0x005F => self.cartridge.write(addr, value),
            0x0080..=0x0081 => self.ivoice.write(addr, value),
            0x0100..=0x01EF => {
                self.scratch_ram[usize::from(addr - 0x0100)] = (value & 0x00FF) as u8;
            }
            0x01F0..=0x01FF => self.psg.write((addr & 0x000F) as u8, (value & 0x00FF) as u8),
            0x0200..=0x035F => self.system_ram[usize::from(addr - 0x0200)] = value,
            0x3800..=0x3FFF => {
                if self.in_vblank {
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
