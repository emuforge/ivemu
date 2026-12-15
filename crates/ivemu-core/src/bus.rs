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
use crate::exec_sound;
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
    /// Whether the STIC is currently inside VBlank Period 1 (`$0000`–`$003F` register access).
    pub in_vblank1: bool,
    /// Whether the STIC is currently inside VBlank Period 1 + 2 (GRAM/GROM access and `SR1`).
    pub in_vblank: bool,
    /// Total CPU cycles executed since reset.
    pub total_cycles: u64,
    /// Fractional CPU-cycle accumulator for 48 kHz audio sample generation.
    audio_accum: f64,
    /// Interleaved stereo `i16` samples generated during the current frame.
    audio_samples: Vec<i16>,
    /// Power-on RAM fill byte.
    ram_fill: u8,
    /// Developer-only log of data reads from EXEC ROM (`$1000`–`$1FFF`) for `forge-firmware`
    /// masking. Always `None` during normal execution.
    pub exec_reads: Option<Vec<u16>>,
    /// Developer-only log of chip/port writes `(addr, value)` for `forge-firmware` comparison.
    /// Always `None` during normal execution.
    pub port_writes: Option<Vec<(u16, u16)>>,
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
            in_vblank1: true,
            in_vblank: true,
            total_cycles: 0,
            audio_accum: 0.0,
            audio_samples: Vec::with_capacity(2048),
            ram_fill,
            exec_reads: None,
            port_writes: None,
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

    /// Switches back to our built-in open-source EXEC replacement (for `forge-firmware`
    /// Resolves the active cartridge header base address (`$5000` by default) from EXEC's `$02F0`
    /// pointer (which holds `hdr_base + $14`, pointing to the 8-word MOB GRAM offset table, or
    /// directly `hdr_base` if a caller wrote a 4K-aligned header address).
    fn exec_header_base(&self) -> u16 {
        let ptr = self.system_ram[0x00F0];
        if ptr >= 0x4814 && self.cartridge.is_mapped(ptr.wrapping_sub(0x14)) {
            ptr.wrapping_sub(0x14)
        } else if ptr >= 0x4800 && (ptr & 0x0FFF) == 0 && self.cartridge.is_mapped(ptr) {
            ptr
        } else {
            0x5000
        }
    }

    /// Parses the live active cartridge header pointed to by `$02F0` (`hdr_base + $14`), so
    /// cartridges that switch `$02F0` between multiple headers at runtime (such as Thunder Castle)
    /// immediately see the new MOB pool, process table, background bitmap pool, and MOB GRAM slots.
    fn live_exec_header(&self) -> exec::CartHeader {
        let hdr_base = self.exec_header_base();
        if self.cartridge.is_mapped(hdr_base) {
            exec::parse_header_at(|a| self.peek(a), hdr_base)
        } else {
            self.exec_state.header
        }
    }

    /// `Watched::use_ours`), parsing the active cartridge header so built-in EXEC traps see the
    /// same header and RNG state as the running console.
    pub fn install_builtin_exec(&mut self) {
        self.exec_rom = exec::build_exec_rom();
        self.builtin_exec = true;
        let hdr_base = self.exec_header_base();
        self.exec_state.header = exec::parse_header_at(|a| self.peek(a), hdr_base);
        self.exec_state.phase = ExecPhase::RunningGame;
        if self.system_ram[0x015E] != 0 {
            self.exec_state.rng_state = self.system_ram[0x015E];
        }
    }

    /// Side-effect-free read of a 16-bit bus address (for developer diagnostics and
    /// `forge-firmware`).
    #[must_use]
    pub fn peek(&self, addr: u16) -> u16 {
        match addr {
            0x0000..=0x003F => self.stic.regs[usize::from(addr)],
            0x0100..=0x01EF => u16::from(self.scratch_ram[usize::from(addr - 0x0100)]),
            0x01F0..=0x01FF => u16::from(self.psg.read((addr & 0x000F) as u8)),
            0x0200..=0x035F => self.system_ram[usize::from(addr - 0x0200)],
            0x1000..=0x1FFF => self.exec_rom[usize::from(addr - 0x1000)] & 0x03FF,
            0x3000..=0x37FF => u16::from(self.grom[usize::from(addr - 0x3000)]),
            0x3800..=0x3FFF => u16::from(self.gram[usize::from(addr & 0x01FF)]),
            _ => self.cartridge.read(addr).unwrap_or(0xFFFF),
        }
    }

    /// Returns `true` if `addr` (`$1000`–`$1FFF`) has an explicit handler in our built-in EXEC.
    #[must_use]
    pub const fn is_builtin_exec_handled(addr: u16) -> bool {
        matches!(
            addr,
            0x1000
                | 0x1004..=0x101D
                | 0x1026
                | 0x1041
                | 0x106C
                | 0x108F
                | 0x10BE
                | 0x1126
                | 0x1127
                | 0x1130
                | 0x114E
                | 0x1150
                | 0x1154
                | 0x11E6
                | 0x11FA
                | 0x12AE
                | 0x12CA
                | 0x141C
                | 0x1477
                | 0x14B7
                | 0x14C3
                | 0x14F1
                | 0x14F2
                | 0x1523
                | 0x152F
                | 0x1607
                | 0x160A
                | 0x1628
                | 0x1629
                | 0x1637
                | 0x163D
                | 0x1668
                | 0x1669
                | 0x166A
                | 0x1670
                | 0x167D
                | 0x169E
                | 0x16B2
                | 0x16B4
                | 0x16CF
                | 0x16D0
                | 0x16D5
                | 0x16D6
                | 0x16DB
                | 0x16DE
                | 0x16E6
                | 0x16E9
                | 0x16F7
                | 0x16FC
                | 0x170F
                | 0x1730
                | 0x1731
                | 0x1738
                | 0x1739
                | 0x1741
                | 0x1742
                | 0x1745
                | 0x174F
                | 0x1757
                | 0x1758
                | 0x1760
                | 0x1766
                | 0x176C
                | 0x1772
                | 0x1777
                | 0x1784
                | 0x178C
                | 0x17A3
                | 0x17AE
                | 0x17B3
                | 0x17B4
                | 0x17C0
                | 0x17C1
                | 0x17D5
                | 0x17FE
                | 0x181E
                | 0x181F
                | 0x1831
                | 0x1838
                | 0x1839
                | 0x1844
                | 0x1853
                | 0x1867
                | 0x1868
                | 0x186C
                | 0x1871
                | 0x187B
                | 0x189E
                | 0x189F
                | 0x18AD
                | 0x18C5
                | 0x18C6
                | 0x18EA
                | 0x18FF
                | 0x1910
                | 0x1937
                | 0x198D
                | 0x1992
                | 0x19A1
                | 0x19A3
                | 0x19A8
                | 0x19A9
                | 0x19AD
                | 0x19AE
                | 0x19B9
                | 0x19BB
                | 0x1A2F
                | 0x1A5E
                | 0x1A61
                | 0x1A62
                | 0x1A71
                | 0x1A76
                | 0x1A83
                | 0x1AA5
                | 0x1AAD
                | 0x1ABD
                | 0x1AF4
                | 0x1B27
                | 0x1B5D
                | 0x1B95
                | 0x1BBB
                | 0x1BBE
                | 0x1BBF
                | 0x1BC2
                | 0x1DDB
                | 0x1DDC
                | 0x1DDF
                | 0x1DF8
                | 0x1DFB
                | 0x1E23
                | 0x1EAD
                | 0x1EB4
                | 0x1EBD
                | 0x1EBE
                | 0x1EC4
                | 0x1ED5
                | 0x1F1B
                | 0x1F1D
                | 0x1F35
                | 0x1FE0..=0x1FFF
        )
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
        self.in_vblank1 = true;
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
        // Let the CP1610 acknowledge any pending VBlank interrupt before trapping idle loops or
        // EXEC entries, just as real hardware checks INTRM before fetching the next opcode.
        if cpu.flag_i && cpu.interruptible && self.stic.irq_pending {
            return None;
        }
        let pc = cpu.pc();
        if !(0x1000..=0x1FFF).contains(&pc) {
            return None;
        }
        match pc {
            // Native CP1610 ISR wrapper ($1004..$101D), synchronous callback return trampoline
            // ($1FF2), and register restore epilogues ($1FF4..$1FFF) execute directly on the CPU.
            0x1004..=0x101D | 0x1FF2 | 0x1FF4..=0x1FFF => None,

            exec::BOOT_TRAP => {
                self.exec_boot(cpu);
                Some(200)
            }
            // $1041: Re-enter EXEC header boot using the header pointer currently stored in $02F0
            // (used by multi-header cartridges such as Bump 'n' Jump and Demo carts).
            // $1041: Re-boot cartridge using the secondary header whose `$5014..=$501B` MOB GRAM
            // table pointer is in `R0` (or `$02F0`), so `hdr_base = ptr - $14`. Proven by Bump 'n'
            // Jump (`$54AC` -> `$5498`), Rocky & Bullwinkle (`$56D0` -> `$56BC`), Factor Fun, and
            // Math Master.
            exec::PROC_DRAIN_RETURN => {
                // Drain remaining queued object/process callbacks for a `$17D5`/`$11FA` caller,
                // then pop the caller's return address via `PULR R7`.
                if let Some((cb, r0, r1, r2, r3)) = self.pop_active_obj_cb() {
                    self.system_ram[0x011B] = r1;
                    cpu.r[0] = r0;
                    cpu.r[1] = r1;
                    cpu.r[2] = r2;
                    cpu.r[3] = r3;
                    cpu.r[4] = cb;
                    cpu.r[5] = exec::PROC_DRAIN_RETURN;
                    cpu.set_pc(cb);
                    cpu.flag_i = true;
                    cpu.interruptible = true;
                } else if let Some(cb) = self.exec_state.pop_pending_proc() {
                    cpu.r[0] = 0;
                    cpu.r[1] = 0;
                    cpu.r[2] = 0;
                    cpu.r[5] = exec::PROC_DRAIN_RETURN;
                    cpu.set_pc(cb);
                    cpu.flag_i = true;
                    cpu.interruptible = true;
                } else {
                    cpu.r[6] = cpu.r[6].wrapping_sub(1);
                    cpu.r[7] = self.read(cpu.r[6]);
                    cpu.flag_i = true;
                    cpu.interruptible = true;
                }
                Some(24)
            }
            0x1041 => {
                let ptr = if cpu.r[0] >= 0x4814 && self.cartridge.is_mapped(cpu.r[0]) {
                    cpu.r[0]
                } else {
                    self.system_ram[0x00F0]
                };
                let hdr_base = if ptr >= 0x4814 && self.cartridge.is_mapped(ptr.wrapping_sub(0x14))
                {
                    ptr.wrapping_sub(0x14)
                } else if ptr >= 0x4800 && self.cartridge.is_mapped(ptr) {
                    ptr
                } else {
                    0x5000
                };
                self.system_ram[0x00F0] = hdr_base.wrapping_add(0x14);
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
                self.exec_default_isr(cpu, false);
                Some(250)
            }
            exec::TITLE_IDLE_LOOP => {
                if self.exec_state.title_exit_ready {
                    self.exec_state.title_exit_ready = false;
                    self.enter_game_main_direct(cpu);
                    Some(120)
                } else {
                    cpu.flag_i = true;
                    cpu.interruptible = true;
                    Some(24)
                }
            }
            exec::EXEC_MAIN_LOOP => {
                if let Some((cb, arg_r0, player)) = self.exec_state.pending_input.take() {
                    cpu.r[0] = arg_r0;
                    cpu.r[1] = player;
                    cpu.r[2] = player;
                    cpu.flag_s = (arg_r0 & 0x8000) != 0;
                    cpu.flag_z = arg_r0 == 0;
                    cpu.r[5] = exec::CALLBACK_RETURN;
                    cpu.set_pc(cb);
                    cpu.flag_i = true;
                    cpu.interruptible = true;
                    Some(24)
                } else if let Some((cb, r0, r1, r2, r3)) = self.pop_active_obj_cb() {
                    self.system_ram[0x011B] = r1;
                    cpu.r[0] = r0;
                    cpu.r[1] = r1;
                    cpu.r[2] = r2;
                    cpu.r[3] = r3;
                    cpu.r[4] = cb;
                    cpu.r[5] = exec::CALLBACK_RETURN;
                    cpu.set_pc(cb);
                    cpu.flag_i = true;
                    cpu.interruptible = true;
                    Some(24)
                } else if let Some(cb) = self.exec_state.pop_pending_proc() {
                    cpu.r[0] = 0;
                    cpu.r[1] = 0;
                    cpu.r[2] = 0;
                    cpu.r[5] = exec::CALLBACK_RETURN;
                    cpu.set_pc(cb);
                    cpu.flag_i = true;
                    cpu.interruptible = true;
                    Some(24)
                } else {
                    cpu.flag_i = true;
                    cpu.interruptible = true;
                    Some(24)
                }
            }
            exec::CALLBACK_RETURN => {
                // Drain any remaining queued periodic processes or input callbacks before idling.
                if let Some((cb, arg_r0, player)) = self.exec_state.pending_input.take() {
                    cpu.r[0] = arg_r0;
                    cpu.r[1] = player;
                    cpu.r[2] = player;
                    cpu.flag_s = (arg_r0 & 0x8000) != 0;
                    cpu.flag_z = arg_r0 == 0;
                    cpu.r[5] = exec::CALLBACK_RETURN;
                    cpu.set_pc(cb);
                    cpu.flag_i = true;
                    cpu.interruptible = true;
                } else if let Some((cb, r0, r1, r2, r3)) = self.pop_active_obj_cb() {
                    self.system_ram[0x011B] = r1;
                    cpu.r[0] = r0;
                    cpu.r[1] = r1;
                    cpu.r[2] = r2;
                    cpu.r[3] = r3;
                    cpu.r[4] = cb;
                    cpu.r[5] = exec::CALLBACK_RETURN;
                    cpu.set_pc(cb);
                    cpu.flag_i = true;
                    cpu.interruptible = true;
                } else if let Some(next_cb) = self.exec_state.pop_pending_proc() {
                    cpu.r[0] = 0;
                    cpu.r[1] = 0;
                    cpu.r[2] = 0;
                    cpu.r[5] = exec::CALLBACK_RETURN;
                    cpu.set_pc(next_cb);
                    cpu.flag_i = true;
                    cpu.interruptible = true;
                } else {
                    cpu.set_pc(exec::EXEC_MAIN_LOOP);
                    cpu.flag_i = true;
                    cpu.interruptible = true;
                }
                Some(12)
            }

            // ---- Publicly documented EXEC utility subroutines (Intellivision Wiki) ----
            // $106C: Skip title screen and launch `$5004` (`MAIN`) directly, resetting objects and
            // process table. Boundary-verified against Blockade Runner and Go for the Gold.
            0x106C => {
                for m in 0..8u16 {
                    self.write(0x031E + m * 8, 0);
                }
                self.enter_game_main_direct(cpu);
                Some(200)
            }
            // $108F: EXEC main idle / process-dispatch loop (games jump here with `J $108F` after
            // initialization; enable interrupts and enter our EXEC main loop).
            0x108F => {
                cpu.flag_i = true;
                cpu.set_pc(exec::EXEC_MAIN_LOOP);
                cpu.interruptible = true;
                Some(12)
            }
            // $1126: EXEC VBlank routine (VBL) called directly (`R5 = $1014`).
            // $10BE: Initialize STIC display mode, border extension, color stack, and border color
            // from cartridge header `$500D..=$5013`, set `$0102 = 3`, and return via `PULR R7`.
            // Boundary-verified against Super NFL Football.
            0x10BE => {
                let hdr_base = self.exec_header_base();
                let hdr = exec::parse_header_at(|a| self.read(a), hdr_base);
                self.stic.write(0x32, hdr.border_ctrl & 0x03, true);
                if hdr.display_mode != 0 {
                    let _ = self.stic.read(0x21, true);
                } else {
                    self.stic.write(0x21, 0, true);
                }
                for (i, &c) in hdr.color_stack.iter().enumerate() {
                    self.stic.write(0x28 + i as u16, u16::from(c), true);
                }
                self.stic.write(0x2C, u16::from(hdr.border_color), true);
                self.scratch_ram[0x02] = 0x03;
                cpu.r[0] = 3;
                cpu.r[1] = 0;
                cpu.r[4] = hdr_base.wrapping_add(0x14);
                cpu.r[5] = 0x002D;
                cpu.r[6] = cpu.r[6].wrapping_sub(1);
                cpu.r[7] = self.read(cpu.r[6]);
                cpu.interruptible = true;
                Some(200)
            }
            0x1126 => {
                self.exec_default_isr(cpu, false);
                Some(250)
            }
            // $1127 / $1130 / $114E / $1150: Tail-jump entries into EXEC VBL (`J $1127` / `J $1150`,
            // after a custom ISR already executed `PSHR R5` at entry; returns via `PULR R7`). Proven
            // by Frogger (`$5A24` -> `$1127`, `$5ED8` -> `$1150`), Carnival, Kool-Aid Man, B-17
            // Bomber, and Super NFL Football (`$1130`).
            0x1127 | 0x1130 | 0x114E | 0x1150 => {
                self.exec_default_isr(cpu, true);
                Some(250)
            }
            // $1154: Copy active EXEC MOB records to STIC MOB registers (`$0000..$001F`),
            // clearing collision latches (`$0018..$001F`). When `R1 == 2`, updates MOBs `0..4`;
            // when `R1 == 1`, updates MOBs `4..8`; otherwise updates all 8. Boundary-verified
            // against Boxing and Sharp Shot.
            0x1154 => {
                let ret_pc = cpu.r[5];
                let (start, end) = match cpu.r[1] {
                    2 => (0usize, 4usize),
                    1 => (4usize, 8usize),
                    _ => (0usize, 8usize),
                };
                self.sync_exec_mob_range(start, end, true);
                cpu.r[0] = 0;
                cpu.r[3] = end as u16;
                cpu.r[4] = 0x031D + (end as u16) * 8;
                cpu.r[5] = end as u16;
                cpu.set_pc(ret_pc);
                cpu.interruptible = true;
                Some(200)
            }
            // $11E6: Copy 8 bytes/words from `[R4++]` to `[R5++]` (1 GRAM card), returning `R1 =
            // $FFFF`, `R4 += 8`, `R5 += 8` via `PULR R7`. Boundary-verified against Thunder Castle.
            0x11E6 => {
                let mut src = cpu.r[4];
                let mut dst = cpu.r[5];
                let mut last = cpu.r[0];
                for _ in 0..8 {
                    let w = self.read(src);
                    self.write(dst, w);
                    last = w;
                    src = src.wrapping_add(1);
                    dst = dst.wrapping_add(1);
                }
                cpu.r[0] = last;
                cpu.r[1] = 0xFFFF;
                cpu.r[4] = src;
                cpu.r[5] = dst;
                cpu.flag_s = true;
                cpu.flag_z = false;
                cpu.r[6] = cpu.r[6].wrapping_sub(1);
                cpu.r[7] = self.read(cpu.r[6]);
                cpu.interruptible = true;
                Some(128)
            }
            // $11FA / $17D5: EXEC per-frame object-callback (`$11FA`) and `$5002` process-table
            // (`$17D5`) dispatchers called from custom game main loops (instead of idling in
            // `$1FEC`). Drains queued callbacks synchronously via `PROC_DRAIN_RETURN` without
            // clobbering STIC registers outside VBlank. Boundary-verified against Armor Battle,
            // Loco-Motion, Motocross, and Mind Strike.
            0x11FA | 0x17D5 => {
                let ret_pc = cpu.r[5];
                if let Some((cb, r0, r1, r2, r3)) = self.pop_active_obj_cb() {
                    self.system_ram[0x011B] = r1;
                    self.write(cpu.r[6], ret_pc);
                    cpu.r[6] = cpu.r[6].wrapping_add(1);
                    cpu.r[0] = r0;
                    cpu.r[1] = r1;
                    cpu.r[2] = r2;
                    cpu.r[3] = r3;
                    cpu.r[4] = cb;
                    cpu.r[5] = exec::PROC_DRAIN_RETURN;
                    cpu.set_pc(cb);
                    cpu.flag_i = true;
                    cpu.interruptible = true;
                } else if pc == 0x17D5
                    && let Some(cb) = self.exec_state.pop_pending_proc()
                {
                    self.write(cpu.r[6], ret_pc);
                    cpu.r[6] = cpu.r[6].wrapping_add(1);
                    cpu.r[0] = 0;
                    cpu.r[1] = 0;
                    cpu.r[2] = 0;
                    cpu.r[5] = exec::PROC_DRAIN_RETURN;
                    cpu.set_pc(cb);
                    cpu.flag_i = true;
                    cpu.interruptible = true;
                } else {
                    exec::return_r5(cpu);
                }
                Some(64)
            }
            // $12AE: Test whether EXEC MOB at `R1` is within tolerance `R4 = (tol_x<<8 | tol_y)`
            // of target `R2 = (tx<<8 | ty)`. If inside, stops the object (`[R1 + 4] = 0`), sets
            // `C = 1`, `R0 = 0`, `R3 = R2`, `R4 = R1 + 4`; if outside, clears `C = 0`, sets
            // `R0 = R3 = R2`, `R4 = tol_y - |dy|` (or `tol_y`), `R5 = tol_x - |dx|`.
            // Boundary-verified against BattleTanks and Racing Cars.
            0x12AE => {
                let ret_pc = cpu.r[5];
                let base = cpu.r[1];
                let ox = i32::from(self.read(base.wrapping_add(2)) >> 8);
                let oy = i32::from(self.read(base.wrapping_add(3)) >> 8);
                let tx = i32::from((cpu.r[2] >> 8) & 0xFF);
                let ty = i32::from(cpu.r[2] & 0xFF);
                let tol_x = i32::from((cpu.r[4] >> 8) & 0xFF);
                let tol_y = i32::from(cpu.r[4] & 0xFF);
                let rem_x = tol_x - (ox - tx).abs();
                let rem_y = tol_y - (oy - ty).abs();
                cpu.r[3] = cpu.r[2];
                if rem_x >= 0 && rem_y >= 0 {
                    let vel_addr = base.wrapping_add(4);
                    self.write(vel_addr, 0);
                    cpu.r[0] = 0;
                    cpu.r[4] = vel_addr;
                    cpu.flag_c = true;
                    cpu.flag_s = false;
                    cpu.flag_z = true;
                } else {
                    cpu.r[0] = cpu.r[2];
                    cpu.r[4] = rem_y as u16;
                    cpu.r[5] = rem_x as u16;
                    cpu.flag_c = false;
                    cpu.flag_s = rem_x < 0;
                    cpu.flag_z = false;
                }
                cpu.set_pc(ret_pc);
                cpu.interruptible = true;
                Some(64)
            }
            // $12CA: Stop EXEC object velocity word at `R2` (`[R2] = 0`), setting `R0 = 0`,
            // `R4 = R2`, `C = 1`, `Z = 1`. Boundary-verified against NBA Basketball.
            0x12CA => {
                let addr = cpu.r[2];
                if (0x031D..=0x035C).contains(&addr) {
                    self.write(addr, 0);
                }
                cpu.r[0] = 0;
                cpu.r[4] = addr;
                cpu.flag_c = true;
                cpu.flag_s = false;
                cpu.flag_z = true;
                exec::return_r5(cpu);
                Some(48)
            }
            // $141C: Activate/recompute EXEC object `R0 & 7` (marks word 5 bit 15 when an
            // animation/timer word is non-zero). Boundary-verified against BurgerTime.
            0x141C => {
                let m = usize::from(cpu.r[0] & 7);
                let base = 0x011D + m * 8;
                if self.system_ram[base + 5] != 0 {
                    self.system_ram[base + 5] |= 0x8000;
                }
                exec::return_r5(cpu);
                Some(48)
            }
            // $1477: Scaled fixed-point velocity step (`delta = (R0 as i16) >> 5; R1 += delta;
            // R0 = delta`). Boundary-verified against Boxing and NHL Hockey.
            0x1477 => {
                let delta = ((cpu.r[0] as i16) >> 5) as u16;
                cpu.r[0] = delta;
                cpu.r[1] = cpu.r[1].wrapping_add(delta);
                cpu.flag_s = (cpu.r[1] & 0x8000) != 0;
                cpu.flag_z = cpu.r[1] == 0;
                exec::return_r5(cpu);
                Some(42)
            }
            // $14B7 / $14C3: Blocking wait for any hand-controller press (`$01FE` right or `$01FF`
            // left non-idle). Spins at `pc` with interrupts enabled while both controllers are idle
            // (`$FF`), then returns with `R0`/`R1` holding controller bytes and `R2 = $01FE`,
            // `R3 = $01FF`. Boundary-verified against Tower of Doom, Zaxxon, Thunder Castle, and
            // Mr. BASIC.
            0x14B7 | 0x14C3 => {
                let p0 = self.read(0x01FF) & 0x00FF;
                let p1 = self.read(0x01FE) & 0x00FF;
                cpu.r[2] = 0x01FE;
                cpu.r[3] = 0x01FF;
                if p0 == 0x00FF && p1 == 0x00FF {
                    cpu.r[0] = 0x00FF;
                    cpu.r[1] = 0x00FF;
                    cpu.set_pc(pc);
                    cpu.flag_i = true;
                    cpu.interruptible = true;
                    Some(64)
                } else {
                    cpu.r[0] = p0;
                    cpu.r[1] = p1;
                    cpu.flag_s = false;
                    cpu.flag_z = false;
                    exec::return_r5(cpu);
                    Some(64)
                }
            }
            // $14F1 / $14F2 / $1523: EXEC hand-controller scanner, debounce (`$011F`/`$0120`,
            // `$0123`/`$0124`), and synchronous `$035D` callback dispatch. `$14F1` returns via
            // `JR R5`; `$14F2` (Star Strike) and `$1523` (SNAFU) are `PULR R7` siblings (and `$1523`
            // does not decrement `$011D`). Boundary-verified against Astrosmash, Armor Battle,
            // Blockade Runner, Mission X, Star Strike, and SNAFU.
            0x14F1 | 0x14F2 | 0x1523 => {
                let ret_pc = cpu.r[5];
                let pop_ret = pc != 0x14F1;
                if pc != 0x1523 {
                    self.scratch_ram[0x1D] = self.scratch_ram[0x1D].wrapping_sub(1);
                }
                if let Some((cb, arg_r0, player)) = self.scan_exec_input(None) {
                    if !pop_ret {
                        self.write(cpu.r[6], ret_pc);
                        cpu.r[6] = cpu.r[6].wrapping_add(1);
                    }
                    cpu.r[0] = arg_r0;
                    cpu.r[1] = 0x011F + player;
                    cpu.r[2] = player;
                    cpu.r[5] = exec::POP_R7_RETURN;
                    cpu.set_pc(cb);
                    cpu.interruptible = true;
                } else {
                    cpu.r[0] = 0x0040;
                    cpu.r[2] = 0x0040;
                    cpu.r[3] = 0;
                    cpu.r[4] = 0;
                    if pop_ret {
                        cpu.r[6] = cpu.r[6].wrapping_sub(1);
                        cpu.r[7] = self.read(cpu.r[6]);
                    } else {
                        cpu.set_pc(ret_pc);
                    }
                    cpu.interruptible = true;
                }
                Some(96)
            }
            // $152F: Single-controller EXEC debounce & `$035D` callback dispatch (`R1 = $011F`
            // left or `$0120` right, `R2 = raw port byte`). Boundary-verified against Masters of
            // the Universe.
            0x152F => {
                let ret_pc = cpu.r[5];
                let player = if cpu.r[1] == 0x0120 { 1u16 } else { 0u16 };
                let raw = (cpu.r[2] & 0x00FF) as u8;
                if let Some((cb, arg_r0, pl)) = self.scan_exec_input(Some((player, raw))) {
                    self.write(cpu.r[6], ret_pc);
                    cpu.r[6] = cpu.r[6].wrapping_add(1);
                    cpu.r[0] = arg_r0;
                    cpu.r[1] = 0x011F + pl;
                    cpu.r[2] = pl;
                    cpu.r[5] = exec::POP_R7_RETURN;
                    cpu.set_pc(cb);
                    cpu.interruptible = true;
                } else {
                    cpu.r[0] = 0x0040;
                    cpu.r[2] = 0x0040;
                    cpu.r[3] = 0;
                    cpu.set_pc(ret_pc);
                    cpu.interruptible = true;
                }
                Some(96)
            }
            // $1607 / $160A: Built-in EXEC short click/tick sound effect (`$160E`, priority `$80`,
            // `$0159 = R0`). `$1607` leaves an active `$80`-priority sound running; `$160A`
            // forces it. Boundary-verified against Crazy Clones, Royal Dealer, and Boxing.
            0x1607 | 0x160A => {
                let ret_pc = cpu.r[5];
                if pc == 0x1607 && self.scratch_ram[0x46] >= 0x80 && self.scratch_ram[0x49] != 0 {
                    cpu.r[1] = u16::from(self.scratch_ram[0x49]);
                    cpu.r[4] = 0x160A;
                } else {
                    let param = (cpu.r[0] & 0x00FF) as u8;
                    self.exec_start_sfx(exec_sound::SOUND_CLICK_PTR, 0x80, param, true);
                    cpu.r[0] = 0;
                    cpu.r[3] = 0x0080;
                    cpu.r[4] = 0x0155;
                    cpu.r[5] = 0;
                }
                cpu.set_pc(ret_pc);
                cpu.interruptible = true;
                Some(80)
            }
            // $1628 / $1629: Polar-to-Cartesian velocity conversion. Given scalar speed in `R0`
            // (or inline `[R5++]` at `$1628`) and 16-way compass direction `0..15` in `R1`
            // (CCW from East: `0=E`, `4=N`, `8=W`, `12=S`), computes `vx = round(2 * speed * cos)`
            // and `vy = round(2 * speed * sin)` (clamped to i8), returning packed `(vx << 8) | vy`
            // in `R0` and `vy & 0xFF` in `R1`. Boundary-verified against BattleTanks, Biplanes,
            // Brickout!, and Sharp Shot.
            0x1628 | 0x1629 => {
                if pc == 0x1628 {
                    cpu.r[0] = self.read(cpu.r[5]);
                    cpu.r[5] = cpu.r[5].wrapping_add(1);
                }
                const COS16: [i32; 16] =
                    [256, 237, 180, 98, 0, -98, -180, -237, -256, -237, -180, -98, 0, 98, 180, 237];
                const SIN16: [i32; 16] =
                    [0, -98, -180, -237, -256, -237, -180, -98, 0, 98, 180, 237, 256, 237, 180, 98];
                let speed = i32::from(cpu.r[0] as i16) * 2;
                let dir = usize::from(cpu.r[1] & 0x0F);
                let scale = |c: i32| -> u8 {
                    let p = speed * c;
                    let r = if p >= 0 { (p + 128) >> 8 } else { -((-p + 128) >> 8) };
                    r.clamp(-128, 127) as i8 as u8
                };
                let vx = scale(COS16[dir]);
                let vy = scale(SIN16[dir]);
                let packed = (u16::from(vx) << 8) | u16::from(vy);
                cpu.r[0] = packed;
                cpu.r[1] = u16::from(vy);
                cpu.flag_s = (packed & 0x8000) != 0;
                cpu.flag_z = packed == 0;
                exec::return_r5(cpu);
                Some(64)
            }
            // $1637 / $163D: Scalar X (`2 * R0 * cos(dir16(R1))`) and Y (`2 * R0 * sin(dir16(R1))`)
            // components returning signed 16-bit result in `R2`. Boundary-verified against Star
            // Strike and Air Strike.
            0x1637 | 0x163D => {
                const COS16: [i32; 16] =
                    [256, 237, 181, 98, 0, -98, -181, -237, -256, -237, -181, -98, 0, 98, 181, 237];
                const SIN16: [i32; 16] =
                    [0, -98, -181, -237, -256, -237, -181, -98, 0, 98, 181, 237, 256, 237, 181, 98];
                let speed = i32::from(cpu.r[0] as i16) * 2;
                let dir = usize::from(cpu.r[1] & 0x0F);
                let coeff = if pc == 0x1637 { COS16[dir] } else { SIN16[dir] };
                let val = ((speed * coeff + 128) >> 8) as i16 as u16;
                cpu.r[2] = val;
                cpu.flag_s = (val & 0x8000) != 0;
                cpu.flag_z = val == 0;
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
            // $1669 / $166A: Sign-extend high byte of R0 to 16 bits (`$1669` via `JR R5`, `$166A`
            // tail-call via `PULR R7`). Boundary-verified against US Ski Team Skiing and AD&D.
            0x1669 | 0x166A => {
                let res = ((cpu.r[0] >> 8) as u8 as i8 as i16) as u16;
                cpu.r[0] = res;
                cpu.flag_s = (res & 0x8000) != 0;
                cpu.flag_z = res == 0;
                if pc == 0x166A {
                    cpu.r[6] = cpu.r[6].wrapping_sub(1);
                    cpu.r[7] = self.read(cpu.r[6]);
                    cpu.interruptible = true;
                } else {
                    exec::return_r5(cpu);
                }
                Some(24)
            }
            // $1670: Clamp signed 16-bit R0 to `[inline_lo, inline_hi]` immediately following
            // `JSR R5, $1670`, advancing R5 by 2 words. Proven by Demon Attack (`8..159`),
            // Illusions (`1..13`), Las Vegas Roulette (`0..99`), Nova Blast (`44..129`, `9..67`).
            0x1670 => {
                let lo = self.read(cpu.r[5]) as i16;
                let hi = self.read(cpu.r[5].wrapping_add(1)) as i16;
                cpu.r[5] = cpu.r[5].wrapping_add(2);
                let val = (cpu.r[0] as i16).clamp(lo.min(hi), lo.max(hi)) as u16;
                cpu.r[0] = val;
                cpu.flag_s = (val & 0x8000) != 0;
                cpu.flag_z = val == 0;
                exec::return_r5(cpu);
                Some(44)
            }
            // $167D: Generate pseudo-random R0-bit integer (0 .. (1 << R0) - 1), updating `$035E`.
            0x167D => {
                let bits = cpu.r[0] & 0x0F;
                if self.system_ram[0x015E] != 0 {
                    self.exec_state.rng_state = self.system_ram[0x015E];
                }
                let raw = self.exec_state.next_rng();
                self.system_ram[0x015E] = raw;
                let res = if bits == 0 { raw } else { raw & ((1u16 << bits) - 1) };
                cpu.r[0] = res;
                cpu.flag_s = (res & 0x8000) != 0;
                cpu.flag_z = res == 0;
                exec::return_r5(cpu);
                Some(32)
            }
            // $169E: Generate pseudo-random number in 0..R0 (or 16-bit if R0 == 0), updating `$035E`.
            0x169E => {
                let bound = cpu.r[0];
                if self.system_ram[0x015E] != 0 {
                    self.exec_state.rng_state = self.system_ram[0x015E];
                }
                let raw = self.exec_state.next_rng();
                self.system_ram[0x015E] = raw;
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
            // $16B2: Load ONE 8-word EXEC object record (8 bidecles) from ROM pointer `R1` into
            // System RAM `R2` (`$031D..=$0355`), preserving `R2`, returning object index in `R0`
            // and `R5 = R2 + 8`. Boundary-verified against AD&D, Air Strike, and Armor Battle.
            0x16B2 => {
                let ret_pc = cpu.r[5];
                let dst = cpu.r[2];
                if (0x031D..=0x0355).contains(&dst) && cpu.r[1] >= 0x4800 {
                    let mut src = cpu.r[1];
                    for i in 0..8u16 {
                        let a = dst.wrapping_add(i);
                        if a > 0x035C {
                            break;
                        }
                        let val = exec::read_bidecle(|p| self.read(p), src);
                        self.write(a, val);
                        src = src.wrapping_add(2);
                    }
                    cpu.r[0] = (dst.wrapping_sub(0x031D) >> 3) & 7;
                    cpu.r[5] = dst.wrapping_add(8);
                }
                cpu.flag_s = false;
                cpu.flag_z = cpu.r[0] == 0;
                cpu.set_pc(ret_pc);
                cpu.interruptible = true;
                Some(128)
            }
            // $16B4: Load `R0` 8-word EXEC object records from ROM pointer `R1` into `R2`.
            0x16B4 => {
                let dst = cpu.r[2];
                if (0x031D..=0x035C).contains(&dst) && cpu.r[1] >= 0x4800 {
                    let words = usize::from(cpu.r[0].clamp(1, 8)) * 8;
                    let mut src = cpu.r[1];
                    for i in 0..words {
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
                Some(96)
            }
            // $16CF / $16D0: Set bit `(R0 & 7)` in EXEC object active/collision bitmask `$011A`.
            // `$16CF` returns via `JR R5`; `$16D0` skips `PSHR R5` and returns via `PULR R7`.
            // Boundary-verified against Armor Battle, Biplanes, Bump 'n' Jump, and Royal Dealer.
            0x16CF | 0x16D0 => {
                self.scratch_ram[0x1A] |= 1u8 << (cpu.r[0] & 7);
                if pc == 0x16D0 {
                    cpu.r[6] = cpu.r[6].wrapping_sub(1);
                    cpu.r[7] = self.read(cpu.r[6]);
                    cpu.interruptible = true;
                } else {
                    exec::return_r5(cpu);
                }
                Some(36)
            }
            // $16D5 / $16D6: Clear bit `(R0 & 7)` in EXEC object active/collision bitmask `$011A`.
            // `$16D5` returns via `JR R5`; `$16D6` skips `PSHR R5` and returns via `PULR R7`.
            // Boundary-verified against Biplanes, Deadly Dogs, Memory Fun, and Royal Dealer.
            0x16D5 | 0x16D6 => {
                self.scratch_ram[0x1A] &= !(1u8 << (cpu.r[0] & 7));
                if pc == 0x16D6 {
                    cpu.r[6] = cpu.r[6].wrapping_sub(1);
                    cpu.r[7] = self.read(cpu.r[6]);
                    cpu.interruptible = true;
                } else {
                    exec::return_r5(cpu);
                }
                Some(36)
            }
            // $16DB: Clear bit `(R0 & 15)` in memory word whose address is inline at `[R5++]`,
            // advancing `R5` by 1. Boundary-verified against Lock 'N' Chase (`R0 = 12` clearing bit
            // 12 of `$031D`) and NFL Football.
            0x16DB => {
                let addr = self.read(cpu.r[5]);
                cpu.r[5] = cpu.r[5].wrapping_add(1);
                let mask = 1u16 << (cpu.r[0] & 0x0F);
                let val = self.read(addr) & !mask;
                self.write(addr, val);
                exec::return_r5(cpu);
                Some(44)
            }
            // $16DE: Clear bit `(R0 & 15)` in `[R1]`, then restore `R1` and `R0` from the stack
            // (`PULR R1; PULR R0`) and return via `JR R5`. Boundary-verified against NHL Hockey.
            0x16DE => {
                let addr = cpu.r[1];
                let mask = 1u16 << (cpu.r[0] & 0x0F);
                let val = self.read(addr) & !mask;
                self.write(addr, val);
                cpu.r[6] = cpu.r[6].wrapping_sub(1);
                cpu.r[1] = self.read(cpu.r[6]);
                cpu.r[6] = cpu.r[6].wrapping_sub(1);
                cpu.r[0] = self.read(cpu.r[6]);
                exec::return_r5(cpu);
                Some(48)
            }
            // $16E6: Set bit `(R0 & 15)` in memory word whose address is inline at `[R5++]`.
            // Boundary-verified against B-17 Bomber (`R0 = 13` setting bit 13 of BACKTAB) and
            // Lock 'N' Chase (`R0 = 15` setting bit 15 of `$031D`).
            0x16E6 => {
                let addr = self.read(cpu.r[5]);
                cpu.r[5] = cpu.r[5].wrapping_add(1);
                let mask = 1u16 << (cpu.r[0] & 0x0F);
                let val = self.read(addr) | mask;
                self.write(addr, val);
                exec::return_r5(cpu);
                Some(44)
            }
            // $16E9: Set bit `(R0 & 15)` in `[R1]`, then restore `R1` and `R0` from the stack
            // (`PULR R1; PULR R0`) and return via `JR R5`. Boundary-verified against NFL Football.
            0x16E9 => {
                let addr = cpu.r[1];
                let mask = 1u16 << (cpu.r[0] & 0x0F);
                let val = self.read(addr) | mask;
                self.write(addr, val);
                cpu.r[6] = cpu.r[6].wrapping_sub(1);
                cpu.r[1] = self.read(cpu.r[6]);
                cpu.r[6] = cpu.r[6].wrapping_sub(1);
                cpu.r[0] = self.read(cpu.r[6]);
                exec::return_r5(cpu);
                Some(48)
            }
            // $16F7: Test whether EXEC MOB at `R1` is within tolerance `R4 = (dx<<8 | dy)` of
            // target `R2 = (x0<<8 | y0)`, setting Carry (`C=1`) if inside. Proven by Astrosmash,
            // Boxing, and Lock 'N' Chase.
            0x16F7 => {
                let base = cpu.r[1];
                let ox = i32::from(self.read(base.wrapping_add(2)) >> 8);
                let oy = i32::from(self.read(base.wrapping_add(3)) >> 8);
                let tx = i32::from((cpu.r[2] >> 8) & 0xFF);
                let ty = i32::from(cpu.r[2] & 0xFF);
                let dx = i32::from((cpu.r[4] >> 8) & 0xFF);
                let dy = i32::from(cpu.r[4] & 0xFF);
                cpu.flag_c = (ox - tx).abs() <= dx && (oy - ty).abs() <= dy;
                exec::return_r5(cpu);
                Some(48)
            }
            // $16FC: Pop packed target `(tx<<8 | ty)` from the stack and test whether `(ox=R2,
            // oy=R3)` is within tolerance `R4 = (tol_x<<8 | tol_y)`, setting `C=1` if inside,
            // `R0 = R2 = R3 = target`, `R5 = tol_x - |ox - tx|`, `R4 = tol_y - |oy - ty|` (or
            // `tol_y` if X failed), then returning via `PULR R7`. Boundary-verified bit-for-bit
            // against B-17 Bomber and Tennis.
            0x16FC => {
                cpu.r[6] = cpu.r[6].wrapping_sub(1);
                let target = self.read(cpu.r[6]);
                let ox = i32::from(cpu.r[2] & 0xFF);
                let oy = i32::from(cpu.r[3] & 0xFF);
                let tx = i32::from((target >> 8) & 0xFF);
                let ty = i32::from(target & 0xFF);
                let tol_x = i32::from((cpu.r[4] >> 8) & 0xFF);
                let tol_y = i32::from(cpu.r[4] & 0xFF);
                let rem_x = tol_x - (ox - tx).abs();
                let rem_y = tol_y - (oy - ty).abs();
                cpu.r[0] = target;
                cpu.r[2] = target;
                cpu.r[3] = target;
                cpu.r[5] = rem_x as u16;
                if rem_x < 0 {
                    cpu.r[4] = tol_y as u16;
                    cpu.flag_c = false;
                    cpu.flag_s = true;
                } else {
                    cpu.r[4] = rem_y as u16;
                    cpu.flag_c = rem_y >= 0;
                    cpu.flag_s = rem_y < 0;
                }
                cpu.flag_z = false;
                cpu.r[6] = cpu.r[6].wrapping_sub(1);
                cpu.r[7] = self.read(cpu.r[6]);
                cpu.interruptible = true;
                Some(64)
            }
            // $170F: Test whether EXEC MOB at `R1` is within tolerance `R4 = (tol_x<<8 | tol_y)` of
            // EXEC MOB index `R3 & 7`, setting Carry (`C=1`) if inside and returning `R0 = R2 = R3`,
            // `R4 = tol_y - |dy|`, `R5 = tol_x - |dx|`. Boundary-verified against NBA Basketball.
            0x170F => {
                let ret_pc = cpu.r[5];
                let base1 = cpu.r[1];
                let base2 = 0x031D_u16.wrapping_add((cpu.r[3] & 7) * 8);
                let x1 = i32::from(self.read(base1.wrapping_add(2)) >> 8);
                let y1 = i32::from(self.read(base1.wrapping_add(3)) >> 8);
                let x2 = i32::from(self.read(base2.wrapping_add(2)) >> 8);
                let y2 = i32::from(self.read(base2.wrapping_add(3)) >> 8);
                let tol_x = i32::from((cpu.r[4] >> 8) & 0xFF);
                let tol_y = i32::from(cpu.r[4] & 0xFF);
                let rem_x = tol_x - (x1 - x2).abs();
                let rem_y = tol_y - (y1 - y2).abs();
                cpu.r[0] = cpu.r[3];
                cpu.r[2] = cpu.r[3];
                cpu.r[4] = rem_y as u16;
                cpu.r[5] = rem_x as u16;
                cpu.flag_c = rem_x >= 0 && rem_y >= 0;
                cpu.flag_s = false;
                cpu.flag_z = false;
                cpu.set_pc(ret_pc);
                cpu.interruptible = true;
                Some(64)
            }
            // $1730 / $1731: Block copy R0 words from [R4++] to [R1++] using R5 as the destination
            // auto-increment pointer. Leaves R4 = src + count, R5 = dst + count (used e.g. by River
            // Raid `MOVR R5, R4; JSR R5, $1738`), R1 = last copied word, R0 = 0. `$1730` returns
            // via `JR R5`; `$1731` skips `PSHR R5` and returns via `PULR R7`.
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
                if pc == 0x1731 {
                    cpu.r[6] = cpu.r[6].wrapping_sub(1);
                    cpu.r[7] = self.read(cpu.r[6]);
                } else {
                    cpu.set_pc(ret_pc);
                }
                cpu.interruptible = true;
                Some(20 + u32::from(count) * 18)
            }
            // $1738 / $1739: Zero R0 words starting at R4, preserving R0 and R1 and advancing R4
            // by count. `$1738` returns via `JR R5`; `$1739` skips `PSHR R5` and returns via
            // `PULR R7` (`R5 = 0`). Boundary-verified across 156 games and Star Wars ESB.
            0x1738 | 0x1739 => {
                let ret_pc = cpu.r[5];
                let count = cpu.r[0];
                let mut dst = cpu.r[4];
                for _ in 0..count {
                    self.write(dst, 0);
                    dst = dst.wrapping_add(1);
                }
                cpu.r[4] = dst;
                cpu.r[5] = 0;
                cpu.flag_s = false;
                cpu.flag_z = true;
                if pc == 0x1739 {
                    cpu.r[6] = cpu.r[6].wrapping_sub(1);
                    cpu.r[7] = self.read(cpu.r[6]);
                } else {
                    cpu.set_pc(ret_pc);
                }
                cpu.interruptible = true;
                Some(20 + u32::from(count) * 16)
            }
            // $1741 / $1742: Fill R0 words starting at R4 with value in R1. Preserves R0 and R1
            // (verified by River Raid's 12-row BACKTAB clear loop at $5221); advances R4 by count.
            // `$1741` returns via `JR R5`; `$1742` skips `PSHR R5` and returns via `PULR R7`.
            // Boundary-verified against Checkers.
            0x1741 | 0x1742 => {
                let ret_pc = cpu.r[5];
                let count = cpu.r[0];
                let val = cpu.r[1];
                let mut dst = cpu.r[4];
                for _ in 0..count {
                    self.write(dst, val);
                    dst = dst.wrapping_add(1);
                }
                cpu.r[4] = dst;
                cpu.r[5] = val;
                cpu.flag_s = false;
                cpu.flag_z = true;
                if pc == 0x1742 {
                    cpu.r[6] = cpu.r[6].wrapping_sub(1);
                    cpu.r[7] = self.read(cpu.r[6]);
                } else {
                    cpu.set_pc(ret_pc);
                }
                cpu.interruptible = true;
                Some(20 + u32::from(count) * 16)
            }
            // $1745: Bit mask `R0 = 1 << (R0 & 15)`. Proven by B-17 Bomber, Dragonfire, Kool-Aid
            // Man, and Atlantis.
            0x1745 => {
                let res = 1u16 << (cpu.r[0] & 0x0F);
                cpu.r[0] = res;
                cpu.flag_s = (res & 0x8000) != 0;
                cpu.flag_z = res == 0;
                exec::return_r5(cpu);
                Some(28)
            }
            // $174F: Pack low bytes of R0 (hi) and R1 (lo) into 16-bit word in R0. Proven by ABPA
            // Backgammon and Hard Hat (`$174F` -> `$19A8`).
            0x174F => {
                let res = ((cpu.r[0] & 0x00FF) << 8) | (cpu.r[1] & 0x00FF);
                cpu.r[0] = res;
                cpu.flag_s = (res & 0x8000) != 0;
                cpu.flag_z = res == 0;
                exec::return_r5(cpu);
                Some(24)
            }
            // $1757 / $1758: Unpack 16-bit word in R0 into signed high byte in R0 and signed low
            // byte in R1 (`$1757` via `JR R5`, `$1758` tail-call via `PULR R7`). Boundary-verified
            // against ABPA Backgammon, PGA Golf, and Takeover.
            0x1757 | 0x1758 => {
                let raw = cpu.r[0];
                let hi = ((raw >> 8) as u8 as i8 as i16) as u16;
                let lo = ((raw & 0xFF) as u8 as i8 as i16) as u16;
                cpu.r[0] = hi;
                cpu.r[1] = lo;
                cpu.flag_s = (lo & 0x8000) != 0;
                cpu.flag_z = lo == 0;
                if pc == 0x1758 {
                    cpu.r[6] = cpu.r[6].wrapping_sub(1);
                    cpu.r[7] = self.read(cpu.r[6]);
                    cpu.interruptible = true;
                } else {
                    exec::return_r5(cpu);
                }
                Some(28)
            }
            // $1760: Read EXEC object descriptor pointer `[R1 + 1]` into `R0` and set S/Z flags
            // (Z=1 if object slot is inactive), preserving `R1`. Proven by Buzz Bombers and Deadly
            // Dogs.
            0x1760 => {
                let desc = self.read(cpu.r[1].wrapping_add(1));
                cpu.r[0] = desc;
                cpu.flag_s = (desc & 0x8000) != 0;
                cpu.flag_z = desc == 0;
                exec::return_r5(cpu);
                Some(24)
            }
            // $1766: Convert EXEC object pointer `R1` (`$031D + m*8`) back into object index `R0`
            // (`0..7`), preserving `R1`. Proven by Astrosmash, Horse Racing, and Math Fun.
            0x1766 => {
                let idx = (cpu.r[1].wrapping_sub(0x031D) >> 3) & 7;
                cpu.r[0] = idx;
                cpu.flag_s = false;
                cpu.flag_z = idx == 0;
                exec::return_r5(cpu);
                Some(24)
            }
            // $176C: Convert EXEC object index `R0` (`0..7`) into MOB database pointer
            // `R1 = $031D + (R0 & 7) * 8`, preserving `R0`. Proven by Frog Bog and Land Battle.
            0x176C => {
                let ptr = 0x031D_u16.wrapping_add((cpu.r[0] & 7) * 8);
                cpu.r[1] = ptr;
                cpu.flag_s = false;
                cpu.flag_z = false;
                exec::return_r5(cpu);
                Some(24)
            }
            // $1772: Convert EXEC object index `R0` (`0..7`) into `R1 = $031D + (R0 & 7)*8` and
            // read integer `(X, Y)` coordinates into `R2` and `R3`. Proven by BattleTanks,
            // BurgerTime, and Memory Fun.
            0x1772 => {
                let base = 0x031D_u16.wrapping_add((cpu.r[0] & 7) * 8);
                let x = self.read(base.wrapping_add(2)) >> 8;
                let y = self.read(base.wrapping_add(3)) >> 8;
                cpu.r[1] = base;
                cpu.r[2] = x;
                cpu.r[3] = y;
                cpu.flag_s = false;
                cpu.flag_z = y == 0;
                exec::return_r5(cpu);
                Some(36)
            }
            // $1777: Read integer `(X, Y)` coordinates of EXEC object at `R1` into `R2` (`[R1+2]>>8`)
            // and `R3` (`[R1+3]>>8`). Proven by Frogger (`$5601`) and Sharp Shot.
            0x1777 => {
                let base = cpu.r[1];
                let x = self.read(base.wrapping_add(2)) >> 8;
                let y = self.read(base.wrapping_add(3)) >> 8;
                cpu.r[2] = x;
                cpu.r[3] = y;
                cpu.flag_s = false;
                cpu.flag_z = y == 0;
                exec::return_r5(cpu);
                Some(32)
            }
            // $1784 / $178C: Squared Euclidean distance between `(x1, y1)` and `(R2, R3)`.
            // `$1784` reads `x1 = [R4] >> 8`, `y1 = [R4+1] >> 8`; `$178C` takes `x1 = R0`, `y1 = R1`.
            // Returns `R0 = R2 - x1`, `R1 = R3 - y1`, `R2 = dx^2 + dy^2`, `R3 = x1`, `R4 = y1`.
            // Boundary-verified against Armor Battle, Atlantis, Beauty & the Beast, and Demon Attack.
            0x1784 | 0x178C => {
                let (x1, y1) = if pc == 0x1784 {
                    (self.read(cpu.r[4]) >> 8, self.read(cpu.r[4].wrapping_add(1)) >> 8)
                } else {
                    (cpu.r[0], cpu.r[1])
                };
                let dx = cpu.r[2].wrapping_sub(x1);
                let dy = cpu.r[3].wrapping_sub(y1);
                let dxi = i32::from(dx as i16);
                let dyi = i32::from(dy as i16);
                let dist_sq = (dxi * dxi + dyi * dyi) as u16;
                cpu.r[0] = dx;
                cpu.r[1] = dy;
                cpu.r[2] = dist_sq;
                cpu.r[3] = x1;
                cpu.r[4] = y1;
                cpu.flag_s = (dist_sq & 0x8000) != 0;
                cpu.flag_z = dist_sq == 0;
                exec::return_r5(cpu);
                Some(80)
            }
            // $17A3: Compute approximate distance between `(R2, R3)` and `([R4]>>8, [R4+1]>>8)`,
            // returning result in `R2`. Proven by Space Battle (`$5C7E`).
            0x17A3 => {
                let x2 = i32::from(self.read(cpu.r[4]) >> 8);
                let y2 = i32::from(self.read(cpu.r[4].wrapping_add(1)) >> 8);
                let dx = (i32::from(cpu.r[2]) - x2).abs();
                let dy = (i32::from(cpu.r[3]) - y2).abs();
                let dist = (dx.max(dy) + (dx.min(dy) >> 1)) as u16;
                cpu.r[2] = dist;
                cpu.flag_s = false;
                cpu.flag_z = dist == 0;
                exec::return_r5(cpu);
                Some(44)
            }
            // $17AE: Deactivate single EXEC object at pointer `R1` (`[R1 + 1] = 0`, `R0 = 0`).
            // Boundary-verified against Armor Battle, BattleTanks, and Buzz Bombers.
            0x17AE => {
                let ptr = cpu.r[1].wrapping_add(1);
                self.write(ptr, 0);
                cpu.r[0] = 0;
                cpu.flag_s = false;
                cpu.flag_z = true;
                exec::return_r5(cpu);
                Some(34)
            }
            // $17B3 / $17B4: Deactivate all 8 EXEC objects (`[OBJ_m + 1] = 0` for `m = 0..8`),
            // returning `R0 = 0`, `R1 = $031D`, `R2 = $FFFF` (`$17B3` via `JR R5`, `$17B4` via
            // `PULR R7`). Boundary-verified against BurgerTime, B-17 Bomber, and Treasure of Tarmin.
            0x17B3 | 0x17B4 => {
                for m in 0..8u16 {
                    self.write(0x031E + m * 8, 0);
                }
                cpu.r[0] = 0;
                cpu.r[1] = 0x031D;
                cpu.r[2] = 0xFFFF;
                cpu.flag_s = true;
                cpu.flag_z = false;
                if pc == 0x17B4 {
                    cpu.r[6] = cpu.r[6].wrapping_sub(1);
                    cpu.r[7] = self.read(cpu.r[6]);
                    cpu.interruptible = true;
                } else {
                    exec::return_r5(cpu);
                }
                Some(120)
            }
            // $17C0: Register-save coroutine prologue for `R0..=R4`: pushes `R0..=R4` and the
            // native `RESTORE_R0_R4` epilogue onto the stack, then returns to `R5` so the caller's
            // single `PULR R7` automatically restores `R4..=R0` and returns to its caller.
            0x17C0 => {
                for r in 0..=4 {
                    let sp = cpu.r[6];
                    self.write(sp, cpu.r[r]);
                    cpu.r[6] = sp.wrapping_add(1);
                }
                let sp = cpu.r[6];
                self.write(sp, exec::RESTORE_R0_R4);
                cpu.r[6] = sp.wrapping_add(1);
                exec::return_r5(cpu);
                Some(56)
            }
            // $17C1: Register-save coroutine prologue for `R1..=R4`: pushes `R1..=R4` and the
            // native `RESTORE_R1_R4` epilogue onto the stack, then returns to `R5` so the caller's
            // single `PULR R7` automatically restores `R4..=R1` and returns to its caller. Proven
            // by Frogger (`$5F44`..`$5FFE`) and Astrosmash (`$5927`..`$59FA`).
            0x17C1 => {
                for r in 1..=4 {
                    let sp = cpu.r[6];
                    self.write(sp, cpu.r[r]);
                    cpu.r[6] = sp.wrapping_add(1);
                }
                let sp = cpu.r[6];
                self.write(sp, exec::RESTORE_R1_R4);
                cpu.r[6] = sp.wrapping_add(1);
                exec::return_r5(cpu);
                Some(48)
            }
            // $17FE: Re-initialize EXEC's `$0125..=$0134` process countdown and status table from
            // the cartridge's `$5002` process table. Boundary-verified against Illusions, Mr. BASIC,
            // and Scarfinger.
            0x17FE => {
                let ret_pc = cpu.r[5];
                let (end_ram, end_tbl) = self.load_exec_proc_table();
                cpu.r[0] = 0;
                cpu.r[4] = end_ram;
                cpu.r[5] = end_tbl;
                cpu.flag_s = false;
                cpu.flag_z = true;
                cpu.set_pc(ret_pc);
                cpu.interruptible = true;
                Some(160)
            }
            // $181E / $181F: Enable `$5002` process entry `R1` (clear bit 7 of its `$0126 + k*2`
            // status byte) and return its callback address in `R0`. `$181E` returns via `JR R5`;
            // `$181F` skips `PSHR R5` and returns via `PULR R7`. Boundary-verified against Mission X,
            // NBA Basketball, PGA Golf, and Turbo.
            0x181E | 0x181F => {
                let ret_pc = cpu.r[5];
                if let Some(k) = self.proc_slot_for(cpu.r[1]) {
                    self.scratch_ram[0x26 + k * 2] &= !0x80;
                    cpu.r[0] = exec::read_bidecle(|p| self.read(p), cpu.r[1]);
                    cpu.r[5] = 0x0127 + (k as u16) * 2;
                }
                cpu.flag_s = (cpu.r[0] & 0x8000) != 0;
                cpu.flag_z = cpu.r[0] == 0;
                if pc == 0x181F {
                    cpu.r[6] = cpu.r[6].wrapping_sub(1);
                    cpu.r[7] = self.read(cpu.r[6]);
                } else {
                    cpu.set_pc(ret_pc);
                }
                cpu.interruptible = true;
                Some(80)
            }
            // $1831: Set countdown `R0` (`$0125 + k*2`) and enable `$5002` process entry `R1`
            // (clear bit 7 of `$0126 + k*2`). Boundary-verified against Lock 'N' Chase and
            // Las Vegas Roulette.
            0x1831 => {
                let ret_pc = cpu.r[5];
                if let Some(k) = self.proc_slot_for(cpu.r[1]) {
                    let cnt = (cpu.r[0] & 0x00FF) as u8;
                    self.scratch_ram[0x25 + k * 2] = cnt;
                    self.scratch_ram[0x26 + k * 2] &= !0x80;
                    let st = self.scratch_ram[0x26 + k * 2];
                    cpu.r[0] = (u16::from(cnt) << 8) | u16::from(st);
                    cpu.r[5] = 0x0125 + (k as u16) * 2;
                }
                cpu.flag_s = (cpu.r[0] & 0x8000) != 0;
                cpu.flag_z = cpu.r[0] == 0;
                cpu.set_pc(ret_pc);
                cpu.interruptible = true;
                Some(80)
            }
            // $1838 / $1839: Disable (stop) `$5002` process entry `R1` by setting bit 7 of
            // `$0126 + k*2`. `$1838` returns via `JR R5`; `$1839` skips `PSHR R5` and returns via
            // `PULR R7`. Boundary-verified against Air Strike, All-Star MLB, Armor Battle,
            // Astrosmash, and Turbo.
            0x1838 | 0x1839 => {
                let ret_pc = cpu.r[5];
                if let Some(k) = self.proc_slot_for(cpu.r[1]) {
                    self.scratch_ram[0x26 + k * 2] |= 0x80;
                    let period = self.read(cpu.r[1].wrapping_add(2)) & 0x00FF;
                    let st = self.scratch_ram[0x26 + k * 2];
                    cpu.r[0] = (period << 8) | u16::from(st);
                    cpu.r[5] = 0x0127 + (k as u16) * 2;
                }
                cpu.flag_s = (cpu.r[0] & 0x8000) != 0;
                cpu.flag_z = cpu.r[0] == 0;
                if pc == 0x1839 {
                    cpu.r[6] = cpu.r[6].wrapping_sub(1);
                    cpu.r[7] = self.read(cpu.r[6]);
                } else {
                    cpu.set_pc(ret_pc);
                }
                cpu.interruptible = true;
                Some(80)
            }
            // $1844: Enable (resume) `$5002` process entry `R1` by clearing bit 7 of `$0126 + k*2`.
            // Boundary-verified against ABPA Backgammon, Armor Battle, and Astrosmash.
            0x1844 => {
                let ret_pc = cpu.r[5];
                if let Some(k) = self.proc_slot_for(cpu.r[1]) {
                    self.scratch_ram[0x26 + k * 2] &= !0x80;
                    let period = self.read(cpu.r[1].wrapping_add(2)) & 0x00FF;
                    let st = self.scratch_ram[0x26 + k * 2];
                    cpu.r[0] = (period << 8) | u16::from(st);
                    cpu.r[5] = 0x0127 + (k as u16) * 2;
                }
                cpu.flag_s = (cpu.r[0] & 0x8000) != 0;
                cpu.flag_z = cpu.r[0] == 0;
                cpu.set_pc(ret_pc);
                cpu.interruptible = true;
                Some(80)
            }
            // $1853: Fill `R0` words starting at `R4` with `R3`, clearing `R0`, advancing `R4` by
            // `count`, and leaving `R5 = R3`. Boundary-verified against Dragonfire and Safecracker.
            0x1853 => {
                let ret_pc = cpu.r[5];
                let count = cpu.r[0];
                let val = cpu.r[3];
                let mut dst = cpu.r[4];
                for _ in 0..count {
                    self.write(dst, val);
                    dst = dst.wrapping_add(1);
                }
                cpu.r[0] = 0;
                cpu.r[4] = dst;
                cpu.r[5] = val;
                cpu.flag_s = false;
                cpu.flag_z = true;
                cpu.set_pc(ret_pc);
                cpu.interruptible = true;
                Some(20 + u32::from(count) * 16)
            }
            // $1867 / $1868: Write NUL-terminated string at R1 to BACKTAB R4 with `R3 |= $8000`
            // (preserving R1, clearing R0, leaving R5 pointing past the NUL terminator). `$1867`
            // returns via `JR R5`; `$1868` skips `PSHR R5` and returns via `PULR R7`.
            // Boundary-verified against Armor Battle, B-17 Bomber, Bump 'n' Jump, and Go for the Gold.
            0x1867 | 0x1868 => {
                let ret_pc = cpu.r[5];
                cpu.r[3] |= 0x8000;
                let end_src = self.exec_print_string_ptr(cpu);
                cpu.r[0] = 0;
                cpu.r[5] = end_src;
                if pc == 0x1868 {
                    cpu.r[6] = cpu.r[6].wrapping_sub(1);
                    cpu.r[7] = self.read(cpu.r[6]);
                } else {
                    cpu.set_pc(ret_pc);
                }
                cpu.interruptible = true;
                Some(80)
            }
            // $186C: Set `R3 |= $8000`, clear `R0` BACKTAB cells at `R4` with `R3`, then print
            // NUL-terminated string from `R1` starting at original `R4` (preserving R1, clearing
            // R0, leaving R5 pointing past NUL). Boundary-verified against Masters of the Universe,
            // PBA Bowling, and Rocky & Bullwinkle.
            0x186C => {
                let ret_pc = cpu.r[5];
                cpu.r[3] |= 0x8000;
                let count = cpu.r[0];
                let start = cpu.r[4];
                let fill = cpu.r[3];
                for i in 0..count {
                    self.write(start.wrapping_add(i), fill);
                }
                cpu.r[4] = start;
                let end_src = self.exec_print_string_ptr(cpu);
                cpu.r[0] = 0;
                cpu.r[5] = end_src;
                cpu.set_pc(ret_pc);
                cpu.interruptible = true;
                Some(100)
            }
            // $1871: Clear `R0` BACKTAB cells at `R4` with `R3`, then print inline NUL-terminated
            // string at `R5` starting at original `R4` with `R3`. Boundary-verified against NBA
            // Basketball, NFL Football, and PBA Bowling.
            0x1871 => {
                let count = cpu.r[0];
                let start = cpu.r[4];
                let fill = cpu.r[3];
                for i in 0..count {
                    self.write(start.wrapping_add(i), fill);
                }
                cpu.r[4] = start;
                self.exec_print_string_inline(cpu);
                cpu.r[0] = 0;
                exec::return_r5(cpu);
                Some(100)
            }
            // $187B: Write inline NUL-terminated string immediately following JSR R5 to BACKTAB R4
            // with `R3 &= !$8000` (preserving all color/FG-BG bits), advancing R5 past NUL.
            0x187B => {
                cpu.r[3] &= !0x8000;
                self.exec_print_string_inline(cpu);
                cpu.r[0] = 0;
                exec::return_r5(cpu);
                Some(80)
            }
            // $189E / $189F: Print unsigned decimal `R0` left-justified in `R1` digits at BACKTAB
            // `R4` with `R3 | $8000` on digits and `R3 & !$8000` in trailing spaces, preserving `R4`
            // and clearing `R0` (`$189E` via `JR R5`, `$189F` tail-call via `PULR R7`).
            // Boundary-verified against ABPA Backgammon, Biplanes, BurgerTime, and B-17 Bomber.
            0x189E | 0x189F => {
                self.exec_print_number_left(cpu, false);
                cpu.r[0] = 0;
                if pc == 0x189F {
                    cpu.r[6] = cpu.r[6].wrapping_sub(1);
                    cpu.r[7] = self.read(cpu.r[6]);
                    cpu.interruptible = true;
                } else {
                    exec::return_r5(cpu);
                }
                Some(120)
            }
            // $18AD: Print unsigned decimal `R0` right-justified zero-padded in `R1` digits at
            // BACKTAB `R4` with attribute `R3`, preserving `R4` and clearing `R0`. Boundary-verified
            // against Air Strike, Bump 'n' Jump, and Buzz Bombers.
            0x18AD => {
                self.exec_print_number_right(cpu, true);
                cpu.r[0] = 0;
                exec::return_r5(cpu);
                Some(120)
            }
            // $18C5 / $18C6: Print unsigned decimal `R0` in `R1` digits at BACKTAB `R4` with
            // attribute `R3`, preserving `R4` and clearing `R0`. When `R3` bit 15 is set, prints
            // left-justified with `0x0000` trailing cells; otherwise right-justified space-padded.
            // Boundary-verified against Armor Battle, Treasure of Tarmin, and Crosswords.
            0x18C5 | 0x18C6 => {
                if (cpu.r[3] & 0x8000) != 0 {
                    self.exec_print_number_left(cpu, true);
                } else {
                    self.exec_print_number_right(cpu, false);
                }
                cpu.r[0] = 0;
                if pc == 0x18C6 {
                    cpu.r[6] = cpu.r[6].wrapping_sub(1);
                    cpu.r[7] = self.read(cpu.r[6]);
                    cpu.interruptible = true;
                } else {
                    exec::return_r5(cpu);
                }
                Some(120)
            }
            // $18EA: Write single digit `R0` (`0..9`) to BACKTAB `[R4++]` with base attribute
            // `R3 & !$0080` (`(R3 & !$0080) | ((R0 & 0xF) << 3)`), suppressing leading zero when
            // `R2 != 0`, clearing `R0` and `R2`, and returning via `PULR R7`. Boundary-verified
            // against Thunder Castle.
            0x18EA => {
                let digit = cpu.r[0] & 0x000F;
                let base_attr = cpu.r[3] & !0x0080;
                let card_word =
                    if digit == 0 && cpu.r[2] != 0 { base_attr } else { base_attr | (digit << 3) };
                self.write(cpu.r[4], card_word);
                cpu.r[4] = cpu.r[4].wrapping_add(1);
                cpu.r[0] = 0;
                cpu.r[2] = 0;
                cpu.r[1] = cpu.r[1].wrapping_sub(1);
                cpu.flag_s = false;
                cpu.flag_z = true;
                cpu.r[6] = cpu.r[6].wrapping_sub(1);
                cpu.r[7] = self.read(cpu.r[6]);
                cpu.interruptible = true;
                Some(64)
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
            // $1937: EXEC keypad/card-game callback helper (`JR R5`). Proven by Las Vegas Poker
            // & Blackjack.
            0x1937 => {
                exec::return_r5(cpu);
                Some(32)
            }
            // $198D: Convert EXEC object index `R0` (`0..7`) into record base pointer
            // `R1 = $031D + (R0 & 7) * 8`, clearing `R5`. Boundary-verified against Donkey Kong,
            // Donkey Kong Junior, and Mouse Trap.
            0x198D => {
                let ret_pc = cpu.r[5];
                cpu.r[1] = 0x031D_u16.wrapping_add((cpu.r[0] & 7) * 8);
                cpu.r[5] = 0;
                cpu.flag_s = false;
                cpu.flag_z = false;
                cpu.set_pc(ret_pc);
                cpu.interruptible = true;
                Some(48)
            }
            // $1992: Convert EXEC object record base pointer `R1` (`$031D + idx * 8`) into object
            // index `R0 = (R1 - $031D) >> 3`, clearing `R5`. Boundary-verified against Super Soccer.
            0x1992 => {
                let ret_pc = cpu.r[5];
                let idx = cpu.r[1].wrapping_sub(0x031D) >> 3;
                cpu.r[0] = idx;
                cpu.r[5] = 0;
                cpu.flag_s = false;
                cpu.flag_z = idx == 0;
                cpu.set_pc(ret_pc);
                cpu.interruptible = true;
                Some(48)
            }
            // $19A1 / $19A3 / $19A8 / $19A9 / $19AD / $19AE / $19B9 / $19BB: Aim/move EXEC object
            // toward target `R2 = (tx<<8|ty)` at speed `R3`, using rounded integer distance
            // `round(sqrt(dx^2 + dy^2))`, signed half-divisor rounded velocity
            // (`(d * 2 * R3 + dist/2) / dist`), and ceiling step count. `$19AD`/`$19AE`/`$19B9`/
            // `$19BB` take object index `R0 & 7` (computing `R1 = $031D + idx*8`); `$19A9`/`$19AE`
            // are `PULR R7` siblings of `$19A8`/`$19AD`; `$19A3`/`$19BB` write velocity only.
            // Boundary-verified against TRON Deadly Discs, NBA Basketball, NFL Football,
            // Championship Tennis, Illusions, Donkey Kong, Triple Challenge, MLB, NASL Soccer, and
            // Crazy Clones.
            0x19A1 | 0x19A3 | 0x19A8 | 0x19A9 | 0x19AD | 0x19AE | 0x19B9 | 0x19BB => {
                let base = if matches!(pc, 0x19AD | 0x19AE | 0x19B9 | 0x19BB) {
                    let ptr = 0x031D_u16.wrapping_add((cpu.r[0] & 7) * 8);
                    cpu.r[1] = ptr;
                    ptr
                } else {
                    cpu.r[1]
                };
                if (0x031D..=0x0355).contains(&base) {
                    let idx = usize::from((base.wrapping_sub(0x031D) >> 3) & 7);
                    let orig_r3 = cpu.r[3];
                    let x = i32::from(self.read(base.wrapping_add(2)) >> 8);
                    let y = i32::from(self.read(base.wrapping_add(3)) >> 8);
                    let tx = i32::from((cpu.r[2] >> 8) & 0xFF);
                    let ty = i32::from(cpu.r[2] & 0xFF);
                    let dx = tx - x;
                    let dy = ty - y;
                    let d2 = (dx * dx + dy * dy) as u32;
                    let dist = d2.isqrt() as i32;
                    let spd = i32::from(orig_r3) * 2;
                    let div_round = |num: i32, den: i32| -> i32 {
                        let adj = num + (den >> 1);
                        let q = adj.unsigned_abs() / den.unsigned_abs();
                        if adj < 0 { -(q as i32) } else { q as i32 }
                    };
                    let (vx, vy) = if dist > 0 && spd > 0 {
                        let vx = div_round(dx * spd, dist).clamp(-128, 127) as i8 as u8;
                        let vy = div_round(dy * spd, dist).clamp(-128, 127) as i8 as u8;
                        (vx, vy)
                    } else {
                        (0u8, 0u8)
                    };
                    let vel = (u16::from(vx) << 8) | u16::from(vy);
                    self.write(base.wrapping_add(4), vel);
                    if matches!(pc, 0x19A3 | 0x19BB) {
                        cpu.r[0] = vel;
                        cpu.r[3] = spd as u16;
                    } else {
                        let steps = if dist > 0 && spd > 0 {
                            ((dist * 32 + (spd >> 1)) / spd).max(1) as u16
                        } else {
                            0
                        };
                        self.write(base.wrapping_add(6), steps);
                        if matches!(pc, 0x19A8 | 0x19A9 | 0x19AD | 0x19AE) {
                            self.write(base.wrapping_add(7), cpu.r[2]);
                            self.scratch_ram[0x3B + idx] = (orig_r3 & 0x00FF) as u8;
                        }
                        cpu.r[0] = idx as u16;
                        cpu.r[3] = (spd + 1) as u16;
                    }
                }
                if matches!(pc, 0x19A9 | 0x19AE) {
                    cpu.r[6] = cpu.r[6].wrapping_sub(1);
                    cpu.r[7] = self.read(cpu.r[6]);
                    cpu.interruptible = true;
                } else {
                    exec::return_r5(cpu);
                }
                Some(200)
            }
            // $1A2F: Compute 16-direction compass angle (`0..15`, CCW from East, screen +y = South)
            // from signed `(dx = R0, dy = R1)` using EXEC's `1/4` and `3/4` slope ratio thresholds
            // (`(0, 0) -> 1`), returning direction in `R1`. Boundary-verified against Deadly Dogs,
            // Frog Bog, NASL Soccer, and NHL Hockey.
            0x1A2F => {
                let dx = i32::from(cpu.r[0] as i16);
                let dy = i32::from(cpu.r[1] as i16);
                let dir: u16 = if dx == 0 && dy == 0 {
                    1
                } else {
                    let ax = dx.abs();
                    let ay = dy.abs();
                    // Quadrant octant step 0..=4 from horizontal axis toward vertical axis:
                    // 0 = horiz, 1 = 22.5 deg, 2 = 45 deg, 3 = 67.5 deg, 4 = vert.
                    let step = if ax >= ay {
                        if 4 * ay < ax {
                            0
                        } else if 4 * ay <= 3 * ax {
                            1
                        } else {
                            2
                        }
                    } else if 4 * ax < ay {
                        4
                    } else if 4 * ax <= 3 * ay {
                        3
                    } else {
                        2
                    };
                    // Map (sign of dx, sign of -dy, step) onto 0..15 CCW from East (screen +y = S).
                    match (dx >= 0, dy <= 0) {
                        (true, true) => step,                // Q1: E (0) -> N (4)
                        (false, true) => 8 - step,           // Q2: W (8) -> N (4)
                        (false, false) => 8 + step,          // Q3: W (8) -> S (12)
                        (true, false) => (16 - step) & 0x0F, // Q4: E (0) -> S (12)
                    }
                };
                cpu.r[1] = dir;
                cpu.flag_s = false;
                cpu.flag_z = dir == 0;
                exec::return_r5(cpu);
                Some(72)
            }
            // $1A5E: Schedule non-blocking one-shot timer in process slot 0 (`R0` ticks, callback
            // `R1` stored at `$0143/$0144`). Boundary-verified against TRON Solar Sailer and
            // Yogi's Frustration.
            0x1A5E => {
                let ret_pc = cpu.r[5];
                let delay = (cpu.r[0] & 0x00FF) as u8;
                let cb = cpu.r[1];
                self.scratch_ram[0x25] = delay;
                self.scratch_ram[0x26] = 0x00;
                self.scratch_ram[0x43] = (cb & 0x00FF) as u8;
                self.scratch_ram[0x44] = (cb >> 8) as u8;
                cpu.r[0] = u16::from(delay) << 8;
                cpu.r[5] = 0x0125;
                cpu.set_pc(ret_pc);
                cpu.interruptible = true;
                Some(80)
            }
            // $1A61 / $1A62: Blocking EXEC sleep via slot 0 (`$1A61`: inline `[R5++]` ticks;
            // `$1A62`: `R0` ticks), storing resume PC in `$0143/$0144`, enabling interrupts, and
            // returning to EXEC's dispatcher via `PULR R7` (symmetric with `$1A71`'s `PSHR R5`).
            // Boundary-verified against Armor Battle, Treasure of Tarmin, MLB, and Memory Fun.
            0x1A61 | 0x1A62 => {
                let (delay, resume_pc) = if pc == 0x1A61 {
                    let d = (self.read(cpu.r[5]) & 0x00FF) as u8;
                    (d, cpu.r[5].wrapping_add(1))
                } else {
                    ((cpu.r[0] & 0x00FF) as u8, cpu.r[5])
                };
                self.scratch_ram[0x25] = delay;
                self.scratch_ram[0x26] = 0x00;
                self.scratch_ram[0x43] = (resume_pc & 0x00FF) as u8;
                self.scratch_ram[0x44] = (resume_pc >> 8) as u8;
                cpu.flag_i = true;
                if cpu.r[6] > 0x02F1 {
                    cpu.r[6] = cpu.r[6].wrapping_sub(1);
                    cpu.r[7] = self.read(cpu.r[6]);
                } else {
                    cpu.set_pc(exec::EXEC_MAIN_LOOP);
                }
                cpu.interruptible = true;
                Some(80)
            }
            // $1A71: Indirect slot-0 process trampoline: pushes `R5` onto the stack and jumps to
            // the bidecle target stored at `$0143/$0144` (so callbacks or resumed `$1A61`/`$1A62`
            // routines return cleanly via `PULR R7` without needing `PSHR R5` at entry). Proven by
            // Q*bert (`$5F28` periodic slot 0), TRON Solar Sailer, Yogi's Frustration, Armor Battle.
            0x1A71 => {
                let target =
                    u16::from(self.scratch_ram[0x43]) | (u16::from(self.scratch_ram[0x44]) << 8);
                if target >= 0x4800 && self.cartridge.is_mapped(target) {
                    self.write(cpu.r[6], cpu.r[5]);
                    cpu.r[6] = cpu.r[6].wrapping_add(1);
                    cpu.set_pc(target);
                    cpu.flag_i = true;
                    cpu.interruptible = true;
                } else {
                    exec::return_r5(cpu);
                }
                Some(40)
            }
            // $1A76: Set sound priority `$0146 = R3 & $FF`, returning via `JR R4`.
            // Boundary-verified against Donkey Kong Junior and Popeye.
            0x1A76 => {
                self.scratch_ram[0x46] = (cpu.r[3] & 0x00FF) as u8;
                cpu.set_pc(cpu.r[4]);
                cpu.interruptible = true;
                Some(44)
            }
            // $1A83: Silence PSG registers `$01F0..$01FD` (mixer `$38`) without modifying sound
            // sequencer state (`$0146`/`$0149`/`$014A`), leaving `R4 = $01FE`, `R5 = 0`.
            // Boundary-verified against Atlantis, Congo Bongo, and Donkey Kong Junior.
            0x1A83 => {
                let ret_pc = cpu.r[5];
                self.exec_silence_psg();
                cpu.r[4] = 0x01FE;
                cpu.r[5] = 0;
                cpu.flag_s = false;
                cpu.flag_z = true;
                cpu.set_pc(ret_pc);
                cpu.interruptible = true;
                Some(36)
            }
            // $1AA5: Stop active EXEC music/SFX (`$0149 = 0`), silence PSG registers
            // `$01F0..$01FD`, and return via `PULR R7`. Boundary-verified against Donkey Kong.
            0x1AA5 => {
                self.scratch_ram[0x49] = 0;
                self.exec_silence_psg();
                cpu.r[3] = 0;
                cpu.r[4] = 0;
                cpu.r[6] = cpu.r[6].wrapping_sub(1);
                cpu.r[7] = self.read(cpu.r[6]);
                cpu.interruptible = true;
                Some(48)
            }
            // $1AAD: EXEC per-frame sound pre-tick (returns `$FFFF` in `R0` when sound idle).
            0x1AAD => {
                if self.scratch_ram[0x49] == 0 {
                    cpu.r[0] = 0xFFFF;
                }
                exec::return_r5(cpu);
                Some(34)
            }
            // $1ABD: EXEC per-frame sound/music sequencer update (`JR R5`). Boundary-verified
            // against AD&D, Mission X, Astrosmash, Popeye, Lock 'N' Chase, and Star Wars.
            0x1ABD => {
                self.tick_exec_sound(cpu);
                cpu.r[0] = u16::from(self.scratch_ram[0x48]);
                cpu.r[1] = 0x0148;
                exec::return_r5(cpu);
                Some(120)
            }
            // $1AF4: Read the next EXEC music note word from `[$035F]`, advance `$035F`, and return
            // its 12-bit AY-3-8914 tone period in `R0` (0 for rest/end), scaled duration in `R1`,
            // and tempo multiplier in `R2`. Boundary-verified against Bump 'n' Jump (`$D1A3`).
            0x1AF4 => {
                let mut ptr = self.system_ram[0x015F];
                let mut extra_ticks: u16 = 0;
                let tempo = u16::from(self.scratch_ram[0x47].max(1));
                let w = loop {
                    let word = self.read(ptr) & 0x03FF;
                    if word == 0 {
                        break 0;
                    }
                    ptr = ptr.wrapping_add(1);
                    if ((word >> 4) & 0x3F) == 0x3F {
                        extra_ticks = extra_ticks.saturating_add((word & 0x0F) * 32);
                    } else {
                        break word;
                    }
                };
                self.system_ram[0x015F] = ptr;
                let note = (w >> 4) & 0x3F;
                let period = if w == 0 || note == 0 {
                    0
                } else {
                    crate::exec_sound::note_to_psg_period(note)
                };
                let dur = match w & 0x07 {
                    0 => 4u16,
                    1 => 20,
                    2 => 12,
                    3 => 6,
                    4 => 8,
                    5 => 24,
                    6 => 16,
                    _ => 32,
                };
                cpu.r[0] = period;
                cpu.r[1] = if w == 0 { 0 } else { (extra_ticks + dur) * tempo };
                cpu.r[2] = tempo;
                cpu.flag_s = (period & 0x8000) != 0;
                cpu.flag_z = period == 0;
                exec::return_r5(cpu);
                Some(120)
            }
            // $1B27 / $1B5D / $1B95: Start EXEC music sequence at `R5` (modes `$02`, `$06`, `$0A`),
            // silencing PSG and returning via `PULR R7`. Boundary-verified against Star Wars,
            // Carnival, Donkey Kong, and Donkey Kong Junior.
            0x1B27 | 0x1B5D | 0x1B95 => {
                let mode = match pc {
                    0x1B27 => 0x02,
                    0x1B5D => 0x06,
                    _ => 0x0A,
                };
                self.exec_start_music(cpu.r[5], mode);
                cpu.r[0] = 0;
                cpu.r[4] = 0x01FE;
                cpu.r[5] = 0;
                cpu.r[6] = cpu.r[6].wrapping_sub(1);
                cpu.r[7] = self.read(cpu.r[6]);
                cpu.interruptible = true;
                Some(120)
            }
            // $1BBB: Start EXEC sound-effect script at `R5` with priority `$80`, returning via
            // `PULR R7`. Boundary-verified against AD&D and Astrosmash.
            0x1BBB => {
                let param = (cpu.r[0] & 0x00FF) as u8;
                self.exec_start_sfx(cpu.r[5], 0x80, param, false);
                cpu.r[0] = 0;
                cpu.r[3] = 0x0080;
                cpu.r[4] = 0x0155;
                cpu.r[5] = 0;
                cpu.r[6] = cpu.r[6].wrapping_sub(1);
                cpu.r[7] = self.read(cpu.r[6]);
                cpu.interruptible = true;
                Some(120)
            }
            // $1BBE: Start EXEC sound-effect script where `[R5]` is priority and `R5+1` is the
            // script pointer, returning via `PULR R7`. Boundary-verified against AD&D, Treasure of
            // Tarmin, Air Strike, Mission X, Popeye, and Lock 'N' Chase.
            0x1BBE => {
                let prio = (self.read(cpu.r[5]) & 0x00FF) as u8;
                let script = cpu.r[5].wrapping_add(1);
                let param = (cpu.r[0] & 0x00FF) as u8;
                self.exec_start_sfx(script, prio, param, false);
                cpu.r[0] = 0;
                cpu.r[3] = u16::from(prio);
                cpu.r[4] = 0x0155;
                cpu.r[5] = 0;
                cpu.r[6] = cpu.r[6].wrapping_sub(1);
                cpu.r[7] = self.read(cpu.r[6]);
                cpu.interruptible = true;
                Some(120)
            }
            // $1BBF / $1BC2: Start EXEC sound-effect script at `R5` with priority in `R3`,
            // returning via `PULR R7` (`$1BC2` starts unconditionally). Boundary-verified against
            // Body Slam!, Deep Pockets, Spiker, and Donkey Kong Junior.
            0x1BBF | 0x1BC2 => {
                let prio = (cpu.r[3] & 0x00FF) as u8;
                let param = (cpu.r[0] & 0x00FF) as u8;
                self.exec_start_sfx(cpu.r[5], prio, param, false);
                cpu.r[0] = 0;
                cpu.r[4] = 0x0155;
                cpu.r[5] = 0;
                cpu.r[6] = cpu.r[6].wrapping_sub(1);
                cpu.r[7] = self.read(cpu.r[6]);
                cpu.interruptible = true;
                Some(120)
            }
            // $1F1B / $1F1D: Built-in EXEC 3-channel warble ring (`$1F21`, priority `$80`; `$1F1B`
            // repeats `$0E` times, `$1F1D` repeats `R0 & $FF` times). Boundary-verified against
            // Crazy Clones, Hypnotic Lights, and Sharp Shot.
            0x1F1B | 0x1F1D => {
                let ret_pc = cpu.r[5];
                let param = if pc == 0x1F1B { 0x0E } else { (cpu.r[0] & 0x00FF) as u8 };
                self.exec_start_sfx(exec_sound::SOUND_RING_PTR, 0x80, param, false);
                cpu.r[0] = 0;
                cpu.r[3] = 0x0080;
                cpu.r[4] = 0x0155;
                cpu.r[5] = 0;
                cpu.set_pc(ret_pc);
                cpu.interruptible = true;
                Some(80)
            }
            // $1F35: Runtime EXEC GRAM card-builder (`JSRD R4, $1F35`) with `$5008`-format table
            // pointer in `R5`, reading bitmaps from the active header's `$5006` (`bg_pic_base`,
            // resolved live from `$02F0 - $14`), returning via `JR R4`. Boundary-verified against
            // Treasure of Tarmin, Body Slam!, Championship Tennis, and Thunder Castle.
            0x1F35 => {
                let bg_base = self.live_exec_header().bg_pic_base;
                let tbl = cpu.r[5];
                if bg_base >= 0x4800
                    && tbl >= 0x4800
                    && self.cartridge.is_mapped(bg_base)
                    && self.cartridge.is_mapped(tbl)
                {
                    self.load_exec_gram(bg_base, tbl);
                }
                cpu.set_pc(cpu.r[4]);
                cpu.interruptible = true;
                Some(400)
            }
            // $1DDB: Square `|R0|` into `R2` (`R2 = |R0| * |R0|`, clearing `R1`). Boundary-verified
            // against Chip Shot, B-17 Bomber, and Deep Pockets.
            0x1DDB => {
                let a = (cpu.r[0] as i16).unsigned_abs();
                let prod = a.wrapping_mul(a);
                cpu.r[1] = 0;
                cpu.r[2] = prod;
                cpu.flag_s = (prod & 0x8000) != 0;
                cpu.flag_z = prod == 0;
                exec::return_r5(cpu);
                Some(120)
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
            // $1DDF: Multiply-accumulate `R2 += R0 * R1`, popping `R3` from the stack and
            // returning via `JR R5`. Boundary-verified against Advanced Dungeons & Dragons (`$5901`).
            0x1DDF => {
                let prod = cpu.r[2].wrapping_add(cpu.r[0].wrapping_mul(cpu.r[1]));
                cpu.r[1] = 0;
                cpu.r[2] = prod;
                cpu.r[6] = cpu.r[6].wrapping_sub(1);
                cpu.r[3] = self.read(cpu.r[6]);
                cpu.flag_s = (prod & 0x8000) != 0;
                cpu.flag_z = prod == 0;
                exec::return_r5(cpu);
                Some(120)
            }
            // $1DF8 / $1DFB: Signed 16-bit divide `R1 / R2` -> signed quotient in `R0`, unsigned
            // remainder in `R1`, `|R2|` in `R2`. `$1DF8` adds `(R2 >> 1)` (half-divisor rounding)
            // to `R1` before dividing. Boundary-verified against Atlantis, Beauty & the Beast,
            // Deep Pockets, Demon Attack, and Adventure.
            0x1DF8 | 0x1DFB => {
                let divisor_i = cpu.r[2] as i16;
                let dividend_i = if pc == 0x1DF8 {
                    (cpu.r[1] as i16).wrapping_add(divisor_i >> 1)
                } else {
                    cpu.r[1] as i16
                };
                let neg = (dividend_i < 0) ^ (divisor_i < 0);
                let a = dividend_i.unsigned_abs();
                let b = divisor_i.unsigned_abs();
                cpu.r[2] = b;
                if let Some(q) = a.checked_div(b) {
                    cpu.r[0] = if neg { (-(q as i32)) as u16 } else { q };
                    cpu.r[1] = a % b;
                } else {
                    cpu.r[0] = 0xFFFF;
                    cpu.r[1] = a;
                }
                cpu.flag_s = (cpu.r[0] & 0x8000) != 0;
                cpu.flag_z = cpu.r[0] == 0;
                exec::return_r5(cpu);
                Some(160)
            }
            // $1E23: Integer square root `R2 = isqrt(R1)`. Boundary-verified against Atlantis,
            // Beauty & the Beast, Championship Tennis, and Chip Shot.
            0x1E23 => {
                let n = u32::from(cpu.r[1]);
                let root = n.isqrt() as u16;
                cpu.r[2] = root;
                cpu.r[0] = 0;
                cpu.flag_s = false;
                cpu.flag_z = root == 0;
                exec::return_r5(cpu);
                Some(160)
            }
            // $1EAD: Sound status check (`JSR R4, $1EAD`) returning active sound mode `$0149` in
            // `R1` via `JR R4`. Boundary-verified against Bomb Squad and Kool-Aid Man.
            0x1EAD => {
                cpu.r[1] = u16::from(self.scratch_ram[0x49]);
                cpu.flag_s = false;
                cpu.flag_z = cpu.r[1] == 0;
                cpu.set_pc(cpu.r[4]);
                cpu.interruptible = true;
                Some(32)
            }
            // $1EB4 / $1EBD / $1EBE / $1EC4 / $1ED5: Built-in EXEC sound effects (buzz, 3-chord
            // chime, short beep) starting our synthesized PSG presets via `exec_start_sfx`. `$1EBE`
            // is the `PULR R7` sibling of `$1EBD`. Boundary-verified against Auto Racing, Carnival,
            // Championship Tennis, AD&D, and Popeye.
            0x1EB4 | 0x1EBD | 0x1EBE | 0x1EC4 | 0x1ED5 => {
                let ret_pc = cpu.r[5];
                let (ptr, prio, param) = match pc {
                    0x1EB4 => (exec_sound::SOUND_BUZZ_PTR, 0x80u8, (cpu.r[0] & 0xFF) as u8),
                    0x1EBD | 0x1EBE => (exec_sound::SOUND_CHIME_PTR, 0x80u8, 0x05u8),
                    0x1EC4 => (exec_sound::SOUND_CHIME_PTR, 0x80u8, (cpu.r[0] & 0xFF) as u8),
                    _ => (exec_sound::SOUND_BEEP_PTR, 0x80u8, (cpu.r[0] & 0xFF) as u8),
                };
                self.exec_start_sfx(ptr, prio, param, true);
                cpu.r[0] = 0;
                cpu.r[3] = u16::from(prio);
                cpu.r[4] = 0x0155;
                cpu.r[5] = 0;
                if pc == 0x1EBE {
                    cpu.r[6] = cpu.r[6].wrapping_sub(1);
                    cpu.r[7] = self.read(cpu.r[6]);
                } else {
                    cpu.set_pc(ret_pc);
                }
                cpu.interruptible = true;
                Some(80)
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

        // $02F0 holds `hdr_base + $14` (the active header's MOB GRAM offset table pointer, `$5014`
        // initially); CP1610 stack starts at `$02F1`.
        self.system_ram[0x00F0] = 0x5014;
        cpu.r[6] = 0x02F1;
        // Install default EXEC VBlank ISR at $0100/$0101 and standard 20 Hz divider (3) at $0102.
        self.scratch_ram[0] = (exec::DEFAULT_ISR_TRAP & 0xFF) as u8;
        self.scratch_ram[1] = (exec::DEFAULT_ISR_TRAP >> 8) as u8;
        self.scratch_ram[2] = 3;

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
            && (!self.cartridge.is_mapped(0x5000)
                || ((w7000 & 0x03FF) == 0x0003
                    && (self.cartridge.read(0x7001).unwrap_or(0) & 0x03FF) != 0x0003))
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
        self.system_ram[0x00F0] = hdr_base.wrapping_add(0x14);
        self.scratch_ram[0x02] = 0x03;
        // Default EXEC motion/boundary scratchpad parameters ($0115..=$011A), verified across
        // Astrosmash, Shark! Shark!, Space Armada, Bump 'n' Jump, Frog Bog, and Buzz Bombers.
        self.scratch_ram[0x15] = 0x0C; // Velocity scale (default << 3)
        self.scratch_ram[0x16] = 0xA0; // Inner X max (160)
        self.scratch_ram[0x17] = 0x08; // Inner X min (8)
        self.scratch_ram[0x18] = 0x60; // Inner Y max (96)
        self.scratch_ram[0x19] = 0x08; // Inner Y min (8)
        self.scratch_ram[0x1A] = 0x00; // Linked MOB mask
        self.exec_state.frame_count = 0;
        self.exec_state.pending_input = None;
        self.exec_state.pending_obj_cb_len = 0;
        self.exec_state.pending_proc_len = 0;
        // Clear prior BACKTAB, deactivate previous EXEC objects, and hide leftover STIC MOBs
        // (e.g. across `$1041` secondary-header boots such as Bump 'n' Jump's title ->
        // player-select transition) before running the new header's post-title hook.
        self.system_ram[..240].fill(0);
        for m in 0..8 {
            self.system_ram[0x011D + m * 8 + 1] = 0;
            self.stic.write(m as u16, 0, true);
        }
        let hdr = exec::parse_header_at(|a| self.read(a), hdr_base);
        self.exec_state.header = hdr;

        // Apply header STIC border color (`$5013`), border extension (`$500D`), and Color Stack
        // (`$500F`–`$5012`). Real EXEC boots in Color Stack mode (`read($0021)`).
        self.apply_header_stic_defaults(hdr);

        // If $500C bit 7 is set, call the code immediately following the NUL-terminated title
        // string. Real EXEC has interrupts enabled (I=true) when entering this hook, with the
        // skip-title return (`POST_TITLE_SKIP_RETURN`) on the stack and the normal title-screen
        // return (`POST_TITLE_HOOK_RETURN`) in `R5`, so `JR R5` or `PSHR R5; ...; PULR R7`
        // returns to the title screen while `PULR R7` / `PULR R5; ...; PULR R7` / `ADDI #3, R5;
        // JR R5` skips directly into `$5004` (`MAIN`).
        if (hdr.flags & 0x0080) != 0 && hdr.title_ptr >= 0x4800 {
            let (_year, _title, after_nul) =
                exec::read_title_string(|a| self.read(a), hdr.title_ptr);
            if self.cartridge.is_mapped(after_nul) {
                self.exec_state.phase = ExecPhase::PostTitleHook;
                self.write(cpu.r[6], exec::POST_TITLE_SKIP_RETURN);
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
            let came_from_title_screen = self.exec_state.phase == ExecPhase::TitleScreen;
            self.exec_state.phase = ExecPhase::RunningGame;
            self.exec_state.frame_count = 0;
            self.exec_state.active_display = true;
            // Clear our built-in title screen text when exiting `TitleScreen`, but preserve
            // custom BACKTAB art drawn by a `$500C` bit-7 hook that skipped the title pause
            // directly into `MAIN` (e.g. Frogger, Carnival, Donkey Kong Junior, Mouse Trap,
            // Scooby Doo's Maze Chase).
            if came_from_title_screen {
                self.system_ram[..240].fill(0);
            }
            let hdr = self.exec_state.header;
            self.apply_header_stic_defaults(hdr);
            self.init_game_exec_tables();
            // Leave the transition frame blanked while MAIN initializes BACKTAB/GRAM/ISR, matching
            // real EXEC: the first RunningGame VBlank enables display ($0020) and latches $500E.
            self.stic.display_enabled = false;
            cpu.r[6] = 0x02F1;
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
        let hook_drew_backtab = came_from_hook
            && self.system_ram[..240].iter().any(|&w| (w & 0x0800) == 0 && ((w >> 3) & 0xFF) != 0);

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
            if self.live_exec_header().display_mode != 0 {
                self.stic.write(0x21, 0, true);
            }
            self.stic.write(0x20, 0, true); // Keep custom title screen enabled
        }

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

    /// Applies cartridge header STIC defaults: border color (`$5013`), border extension (`$500D`),
    /// Color Stack entries (`$500F` to `$5012`), and Color Stack display mode (`read($0021)`).
    /// Header `$500E` Foreground/Background selection is deferred to the first `RunningGame` VBlank
    /// handled by EXEC's own ISR (`$1026`/`$1126`), so cartridges that install a custom VBlank ISR
    /// and never use EXEC display management (such as Pitfall! and River Raid) stay in Color Stack.
    fn apply_header_stic_defaults(&mut self, hdr: exec::CartHeader) {
        self.stic.write(0x2C, u16::from(hdr.border_color & 0x0F), true);
        self.stic.write(0x32, hdr.border_ctrl & 0x0003, true);
        let _ = self.stic.read(0x21, true);
        for (i, &c) in hdr.color_stack.iter().enumerate() {
            self.stic.write(0x28 + i as u16, u16::from(c), true);
        }
    }

    /// Scans hand controllers (`$01FF` left, `$01FE` right), updates EXEC debounce bytes
    /// (`$011F`/`$0120`, `$0123`/`$0124`), and returns any newly triggered `$035D` callback
    /// `(cb_addr, arg_r0, player)`. When `single` is `Some((player, raw))`, scans only that
    /// controller (`$152F`); otherwise scans both (`$14F1` / VBlank ISR).
    fn scan_exec_input(&mut self, single: Option<(u16, u8)>) -> Option<(u16, u16, u16)> {
        let (left, right, prev_left, prev_right) = match single {
            Some((0, raw)) => {
                let pl = self.exec_state.prev_left;
                self.exec_state.prev_left = raw;
                (raw, self.exec_state.prev_right, pl, self.exec_state.prev_right)
            }
            Some((_, raw)) => {
                let pr = self.exec_state.prev_right;
                self.exec_state.prev_right = raw;
                (self.exec_state.prev_left, raw, self.exec_state.prev_left, pr)
            }
            None => {
                let l = self.input.left.to_port_byte();
                let r = self.input.right.to_port_byte();
                let pl = self.exec_state.prev_left;
                let pr = self.exec_state.prev_right;
                self.exec_state.prev_left = l;
                self.exec_state.prev_right = r;
                (l, r, pl, pr)
            }
        };

        // Update EXEC controller scratchpad shadows ($011F/$0120 state, $0123/$0124 pending).
        let left_inv = !left;
        let right_inv = !right;
        if single.is_none() || single.is_some_and(|(p, _)| p == 0) {
            self.scratch_ram[0x23] = left_inv;
            self.scratch_ram[0x1F] = if left_inv == 0 { 0x40 } else { left_inv };
        }
        if single.is_none() || single.is_some_and(|(p, _)| p == 1) {
            self.scratch_ram[0x24] = right_inv;
            self.scratch_ram[0x20] = if right_inv == 0 { 0x40 } else { right_inv };
        }

        let table = self.system_ram[0x015D];
        if table < 0x4800 || !self.cartridge.is_mapped(table) {
            return None;
        }

        let left_edge = (single.is_none() || single.is_some_and(|(p, _)| p == 0))
            && left != 0xFF
            && left != prev_left;
        let right_edge = (single.is_none() || single.is_some_and(|(p, _)| p == 1))
            && right != 0xFF
            && right != prev_right;
        let release_edge = ((single.is_none() || single.is_some_and(|(p, _)| p == 0))
            && left == 0xFF
            && prev_left != 0xFF)
            || ((single.is_none() || single.is_some_and(|(p, _)| p == 1))
                && right == 0xFF
                && prev_right != 0xFF);
        if left_edge || right_edge {
            let (ctrl, player) =
                if left_edge { (self.input.left, 0u16) } else { (self.input.right, 1u16) };
            if let Some(key) = Self::decode_controller_key(ctrl.keypad) {
                let cb = exec::read_bidecle(|a| self.read(a), table.wrapping_add(2));
                if cb >= 0x4800 && self.cartridge.is_mapped(cb) {
                    return Some((cb, key, player));
                }
            } else if ctrl.action_top || ctrl.action_left || ctrl.action_right {
                let btn = if ctrl.action_top {
                    1
                } else if ctrl.action_left {
                    2
                } else {
                    3
                };
                let cb = exec::read_bidecle(|a| self.read(a), table.wrapping_add(4));
                if cb >= 0x4800 && self.cartridge.is_mapped(cb) {
                    return Some((cb, btn, player));
                }
                let cb2 = exec::read_bidecle(|a| self.read(a), table.wrapping_add(2));
                if cb2 >= 0x4800 && self.cartridge.is_mapped(cb2) {
                    return Some((cb2, 11, player));
                }
            } else if let Some(dir) = ctrl.disc.exec_dir() {
                let cb = exec::read_bidecle(|a| self.read(a), table);
                if cb >= 0x4800 && self.cartridge.is_mapped(cb) {
                    return Some((cb, dir, player));
                }
            }
        } else if release_edge {
            // Disc release (neutral): notify `$035D` slot 0 with `R0 = $FFFF` (-1) so games such
            // as Q*bert clear their held-direction state instead of continuing to move after a tap.
            let left_disc_rel = (single.is_none() || single.is_some_and(|(p, _)| p == 0))
                && left == 0xFF
                && (!prev_left & 0xE0) == 0
                && (!prev_left & 0x1F) != 0;
            let right_disc_rel = (single.is_none() || single.is_some_and(|(p, _)| p == 1))
                && right == 0xFF
                && (!prev_right & 0xE0) == 0
                && (!prev_right & 0x1F) != 0;
            if left_disc_rel || right_disc_rel {
                let player = if left_disc_rel { 0u16 } else { 1u16 };
                let cb = exec::read_bidecle(|a| self.read(a), table);
                if cb >= 0x4800 && self.cartridge.is_mapped(cb) {
                    return Some((cb, 0xFFFF, player));
                }
            }
            if self.system_ram[..240].iter().all(|&w| w == 0) {
                let cb2 = exec::read_bidecle(|a| self.read(a), table.wrapping_add(2));
                if cb2 >= 0x4800 && self.cartridge.is_mapped(cb2) {
                    return Some((cb2, 11, 0));
                }
            }
        }
        None
    }

    /// Scans hand controllers during VBlank and queues any triggered `$035D` callback into
    /// `exec_state.pending_input` for main-context dispatch at `EXEC_MAIN_LOOP`.
    fn poll_exec_input(&mut self) {
        if self.exec_state.pending_input.is_some() {
            return;
        }
        if let Some(ev) = self.scan_exec_input(None) {
            self.exec_state.pending_input = Some(ev);
        }
    }

    /// Default EXEC VBlank ISR (`$1026` / `$1126` / `$1127` / `$114E` / `$1150`), called via `$1004`
    /// or from custom game ISRs. If `pop_return` is `true` (`$1127`/`$114E`/`$1150`), returns via
    /// `PULR R7` instead of `JR R5`.
    fn exec_default_isr(&mut self, cpu: &mut Cp1610, pop_return: bool) {
        self.exec_state.frame_count = self.exec_state.frame_count.wrapping_add(1);
        let next_div = match self.scratch_ram[0x02] {
            0 => 2,
            v => v - 1,
        };
        self.scratch_ram[0x02] = next_div;
        self.exec_state.sub_tick = next_div;

        // Keep STIC display enabled during VBlank while EXEC owns the screen.
        if self.exec_state.active_display {
            self.stic.write(0x20, 0, true);
        }
        if matches!(self.exec_state.phase, ExecPhase::RunningGame | ExecPhase::PostTitleHook)
            && self.exec_state.frame_count == 1
            && self.live_exec_header().display_mode != 0
        {
            self.stic.write(0x21, 0, true);
        }

        match self.exec_state.phase {
            ExecPhase::TitleScreen => {
                // Keep EXEC sound/music ticking during title screens (Frogger, Carnival, etc.).
                self.tick_exec_sound(cpu);
                let left = self.input.left.to_port_byte();
                let right = self.input.right.to_port_byte();
                let prev_left = self.exec_state.prev_left;
                let prev_right = self.exec_state.prev_right;
                let any_press =
                    (left != 0xFF && left != prev_left) || (right != 0xFF && right != prev_right);
                self.exec_state.prev_left = left;
                self.exec_state.prev_right = right;
                self.exec_state.title_frames += 1;
                if any_press && self.exec_state.title_frames >= 10 {
                    self.exec_state.title_exit_ready = true;
                }
            }
            ExecPhase::RunningGame | ExecPhase::PostTitleHook => {
                // Keep EXEC RNG seed ($035E) updated, sync EXEC MOB database ($031D..$035C) into
                // STIC MOB registers during VBlank, tick periodic `$5002` processes at 20 Hz, and
                // poll `$035D` hand-controller callbacks (dispatched cleanly in main context at
                // `EXEC_MAIN_LOOP` regardless of custom ISR stack depth).
                let rng = self.exec_state.next_rng();
                self.system_ram[0x015E] = rng;
                self.sync_exec_mobs();
                self.tick_exec_sound(cpu);
                if self.exec_state.sub_tick == 0 {
                    self.tick_exec_procs();
                }
                self.poll_exec_input();
                if let Some(cb) = self.exec_state.tick_timers() {
                    self.exec_state.push_pending_proc(cb);
                }
            }
            ExecPhase::Boot => {}
        }

        // Return to $1014 (either via PULR R7 for $1127/$114E/$1150 or JR R5 for $1026/$1126).
        if pop_return {
            cpu.r[6] = cpu.r[6].wrapping_sub(1);
            cpu.r[7] = self.read(cpu.r[6]);
            cpu.interruptible = true;
        } else {
            exec::return_r5(cpu);
        }
    }

    /// Loads the cartridge's `$5002` periodic process table into `scratch_ram[$0125..=$0134]` and
    /// `exec_state.procs`, returning `(end_scratch_addr, end_table_addr)`.
    fn load_exec_proc_table(&mut self) -> (u16, u16) {
        let proc_table = self.live_exec_header().process_table;
        let mut entries = [(0u16, 0u16, 0u16); 8];
        let mut count = 0usize;
        let mut ptr = proc_table;
        if proc_table >= 0x4800 && self.cartridge.is_mapped(proc_table) {
            for _ in 0..8 {
                let addr = exec::read_bidecle(|a| self.read(a), ptr);
                if addr == 0 {
                    ptr = ptr.wrapping_add(2);
                    break;
                }
                let period_lo = (self.read(ptr.wrapping_add(2)) & 0x00FF) as u8;
                let init_status = (self.read(ptr.wrapping_add(3)) & 0x00FF) as u8;
                ptr = ptr.wrapping_add(4);
                self.scratch_ram[0x25 + count * 2] = period_lo;
                self.scratch_ram[0x26 + count * 2] = init_status;
                entries[count] = (addr, u16::from(period_lo), u16::from(init_status));
                count += 1;
            }
        }
        self.exec_state.init_procs(entries);
        (0x0125 + (count as u16) * 2, ptr)
    }

    /// Maps a `$5002` process-table entry pointer `r1` to its slot index `0..8`.
    fn proc_slot_for(&self, r1: u16) -> Option<usize> {
        let base = self.live_exec_header().process_table;
        if base < 0x4800 || r1 < base {
            return None;
        }
        let off = r1.wrapping_sub(base);
        let k = usize::from(off / 4);
        (k < 8).then_some(k)
    }

    /// Advances active `$5002` process countdowns in `scratch_ram[$0125..=$0134]` by one 20 Hz
    /// tick and queues due callbacks (including `$1A71` one-shot timers stored at `$0143/$0144`).
    ///
    /// Each slot holds a 15-bit little-endian countdown across `$0125 + k*2` (low 8 bits) and
    /// `$0126 + k*2` bits 6..0 (high 7 bits), with bit 7 of `$0126 + k*2` indicating suspended.
    /// On expiry, both bytes are reloaded from the ROM `$5002` entry (words 2 and 3), so entries
    /// with bit 7 set in word 3 (e.g. BurgerTime's `$52FC` level-start delay) automatically
    /// re-suspend as one-shots after firing once.
    fn tick_exec_procs(&mut self) {
        let mut due = [0u16; 8];
        let mut due_len = 0usize;
        for k in 0..8 {
            let (cb, reload_lo, reload_hi_status) = self.exec_state.procs[k];
            let status = self.scratch_ram[0x26 + k * 2];
            if (status & 0x80) != 0 {
                continue;
            }
            // Slot 0 (or any `$1A71` entry) dispatches indirectly through `$0143/$0144`.
            // Reloading `reload_lo`/`reload_hi_status` from the ROM `$5002` table handles both
            // one-shot `$1A71` entries (`word 3 = $80`, used by `$1A5E`/`$1A61`/`$1A62`) and
            // periodic `$1A71` entries (`word 3 = $00`, used by Q*bert's `$5F28` tick loop).
            let is_indirect = cb == 0x1A71 || (k == 0 && cb == 0);
            if cb == 0 && !is_indirect {
                continue;
            }
            let cnt = u16::from(self.scratch_ram[0x25 + k * 2]) | (u16::from(status & 0x7F) << 8);
            let next = cnt.saturating_sub(1);
            if next == 0 {
                if is_indirect {
                    if cb == 0x1A71 {
                        self.scratch_ram[0x25 + k * 2] = (reload_lo & 0xFF) as u8;
                        self.scratch_ram[0x26 + k * 2] = (reload_hi_status & 0xFF) as u8;
                    } else {
                        self.scratch_ram[0x25] = 1;
                        self.scratch_ram[0x26] |= 0x80;
                    }
                    let target = u16::from(self.scratch_ram[0x43])
                        | (u16::from(self.scratch_ram[0x44]) << 8);
                    if target >= 0x4800 && self.cartridge.is_mapped(target) {
                        due[due_len] = 0x1A71;
                        due_len += 1;
                    }
                } else {
                    self.scratch_ram[0x25 + k * 2] = (reload_lo & 0xFF) as u8;
                    self.scratch_ram[0x26 + k * 2] = (reload_hi_status & 0xFF) as u8;
                    if cb >= 0x4800 && self.cartridge.is_mapped(cb) {
                        due[due_len] = cb;
                        due_len += 1;
                    }
                }
            } else {
                self.scratch_ram[0x25 + k * 2] = (next & 0xFF) as u8;
                self.scratch_ram[0x26 + k * 2] = ((next >> 8) & 0x7F) as u8;
            }
        }
        for &addr in &due[..due_len] {
            self.exec_state.push_pending_proc(addr);
        }
    }

    /// Loads the cartridge's `$5002` periodic process table and initial `$5006`/`$5008` GRAM
    /// background cards when entering `RunningGame`.
    fn init_game_exec_tables(&mut self) {
        if self.scratch_ram[2] == 0 {
            self.scratch_ram[2] = 3;
        }
        let hdr = self.exec_state.header;
        let _ = self.load_exec_proc_table();

        // Load initial background GRAM cards using the `$5008` (`gram_pic_base`) card-builder
        // script and `$5006` (`bg_pic_base`) bitmap pool.
        if hdr.bg_pic_base >= 0x4800
            && hdr.gram_pic_base >= 0x4800
            && self.cartridge.is_mapped(hdr.bg_pic_base)
            && self.cartridge.is_mapped(hdr.gram_pic_base)
        {
            self.load_exec_gram(hdr.bg_pic_base, hdr.gram_pic_base);
        }
    }

    /// Executes the cartridge's `$5008` (`gram_pic_base`) or `$1F35` GRAM card-builder table
    /// against its `$5006` (`bg_pic_base`) bitmap pool, `GROM`, and already-built `GRAM`.
    ///
    /// Bit layout (verified against AD&D, BurgerTime, Lock 'N' Chase, Frogger, Astrosmash,
    /// BattleTanks, Shark! Shark!, and Night Stalker):
    /// - Word 0: total number of GRAM cards `N` (`0..=64`) to populate at `GRAM[0..N]`.
    /// - Stream of 1-word (`cmd & 1 == 0`) or 2-word (`cmd & 1 == 1`, followed by `ext`) entries:
    ///   - `idx = (cmd >> 1) & 0x3F` (6-bit card index within selected bank)
    ///   - `invert = (cmd & 0x0080) != 0` (bitwise NOT `^ 0xFF`)
    ///   - `yflip = (cmd & 0x0100) != 0` (reverse row order)
    ///   - `xflip = (cmd & 0x0200) != 0` (reverse bits in each row)
    ///   - `cnt = 1 + ((ext >> 7) & 7)` when `has_ext`, else `1`
    ///   - `rot90 = has_ext && (ext & 0x0008) != 0` (90-degree clockwise rotation)
    ///   - Source selection from `ext & 0x0070`:
    ///     - `ext & 0x10 != 0` (`0x10`/`0x30`/`0x50`/`0x70`): `GROM[(((ext >> 5) & 3) << 6) | idx + k]`
    ///     - `ext & 0x40 != 0` (`0x40`): already-built `GRAM[(idx + k) & 0x3F]`
    ///     - otherwise (`0x00`/`0x20`): `bg_pic_base[((((ext >> 5) & 1) << 6) | idx) + k]`.
    fn load_exec_gram(&mut self, bg_base: u16, gram_table: u16) {
        let total = usize::from((self.read(gram_table) & 0x03FF).min(64));
        if total == 0 || total == 0x03FF {
            return;
        }
        let mut p = gram_table.wrapping_add(1);
        let mut dst = 0usize;
        let mut steps = 0usize;
        while dst < total && steps < 64 {
            steps += 1;
            let Some(raw_cmd) = self.cartridge.read(p) else { break };
            let cmd = raw_cmd & 0x03FF;
            p = p.wrapping_add(1);
            let has_ext = (cmd & 1) != 0;
            let ext = if has_ext {
                let Some(raw_ext) = self.cartridge.read(p) else { break };
                p = p.wrapping_add(1);
                raw_ext & 0x03FF
            } else {
                0
            };

            // Procedural single-card GRAM generator (`has_ext` and `ext & 7 != 0`):
            // - `ext & 7 == 4`: 4x4 double-pixel bitmap (16 bits across cmd[9..1] and ext[9..3])
            // - `ext & 1 == 1`: 14-bit diagonal/horizontal/vertical chain-code curve/fill
            // - `ext & 3 == 2`: 10-bit horizontal/up/down chain-code curve/fill (mode 2 = rot90 CCW)
            if has_ext && (ext & 0x0007) != 0 {
                let card = build_exec_procedural_gram_card(cmd, ext);
                self.gram[dst * 8..dst * 8 + 8].copy_from_slice(&card);
                dst += 1;
                continue;
            }

            let cnt = if has_ext { 1 + usize::from((ext >> 7) & 7) } else { 1 };
            let invert = (cmd & 0x0080) != 0;
            let yflip = (cmd & 0x0100) != 0;
            let xflip = (cmd & 0x0200) != 0;
            let rot90 = has_ext && (ext & 0x0008) != 0;
            let idx = usize::from((cmd >> 1) & 0x3F);

            for k in 0..cnt {
                if dst >= total {
                    break;
                }
                let mut card = [0u8; 8];
                if has_ext && (ext & 0x0010) != 0 {
                    let bank = usize::from((ext >> 5) & 0x03);
                    let src_card = ((bank << 6) | idx).wrapping_add(k) & 0xFF;
                    card.copy_from_slice(&self.grom[src_card * 8..src_card * 8 + 8]);
                } else if has_ext && (ext & 0x0040) != 0 {
                    let src_card = (idx + k) & 0x3F;
                    card.copy_from_slice(&self.gram[src_card * 8..src_card * 8 + 8]);
                } else {
                    let bank = if has_ext { usize::from((ext >> 5) & 0x01) } else { 0 };
                    let card_idx = ((bank << 6) | idx) + k;
                    let src_addr = bg_base.wrapping_add((card_idx * 8) as u16);
                    for (r, byte) in card.iter_mut().enumerate() {
                        *byte = (self.cartridge.read(src_addr.wrapping_add(r as u16)).unwrap_or(0)
                            & 0xFF) as u8;
                    }
                }
                if yflip {
                    card.reverse();
                }
                if xflip {
                    for b in &mut card {
                        *b = b.reverse_bits();
                    }
                }
                if rot90 {
                    let mut rot = [0u8; 8];
                    for (r, slot) in rot.iter_mut().enumerate() {
                        let mut out = 0u8;
                        for (c, &src_row) in card.iter().enumerate() {
                            if ((src_row >> (7 - r)) & 1) != 0 {
                                out |= 1 << c;
                            }
                        }
                        *slot = out;
                    }
                    card = rot;
                }
                if invert {
                    for b in &mut card {
                        *b = !*b;
                    }
                }
                self.gram[dst * 8..dst * 8 + 8].copy_from_slice(&card);
                dst += 1;
            }
        }
    }

    /// Maps EXEC scratchpad velocity scale byte `$0115` to the left-shift applied to signed 8-bit
    /// velocity components `(vx, vy)` when adding to 8.8 fixed-point positions `(X, Y)`.
    ///
    /// Boundary-verified across PGA Golf (`$00` -> `<< 2`), Space Armada & Frog Bog (`$02` ->
    /// `<< 4`), Space Spartans (`$04` -> `<< 6`), Sub Hunt & Sea Battle (`$09` -> `<< 1`), Shark!
    /// Shark! & Bump 'n' Jump (`$0C` default -> `<< 3`), Astrosmash (`$0E` -> `<< 5`), and Buzz
    /// Bombers (`$10` -> `<< 7`).
    fn exec_velocity_shift(scale: u8) -> u32 {
        match scale {
            0x00 => 2,
            0x02 => 4,
            0x04 => 6,
            0x06 => 8,
            0x09 => 1,
            0x0C => 3,
            0x0E => 5,
            0x10 => 7,
            _ => 3,
        }
    }

    /// Syncs active EXEC 8-word object records (`$031D..=$035C`) into STIC MOB registers
    /// (`$0000..=$0017`) and loads 16-row GRAM sprites from `$5000` (`mob_pic_base`) via each
    /// object's `+1` descriptor during VBlank.
    fn sync_exec_mobs(&mut self) {
        self.sync_exec_mob_range(0, 8, false);
    }

    /// Syncs EXEC MOBs `start..end` into STIC registers. When `via_bus` is `true` (`$1154`),
    /// writes through the bus (including clearing STIC collision registers `$0018..$001F`).
    fn sync_exec_mob_range(&mut self, start: usize, end: usize, via_bus: bool) {
        let live_hdr = self.live_exec_header();
        let mob_base = live_hdr.mob_pic_base;
        let has_mob_pics = mob_base >= 0x4800 && self.cartridge.is_mapped(mob_base);

        let linked_mask = self.scratch_ram[0x1A];
        for m in start..end.min(8) {
            let base = 0x011D + m * 8; // $031D - $0200
            let attr = self.system_ram[base];
            let desc = self.system_ram[base + 1];
            let mut x_fp = self.system_ram[base + 2];
            let mut y_fp = self.system_ram[base + 3];
            if m > 0 && (linked_mask & (1u8 << m)) != 0 {
                let prev_base = base - 8;
                x_fp = self.system_ram[prev_base + 2];
                y_fp = self.system_ram[prev_base + 3];
                self.system_ram[base + 2] = x_fp;
                self.system_ram[base + 3] = y_fp;
            }
            let vel = self.system_ram[base + 4];
            let use_exec_gram = has_mob_pics && desc >= 0x4800 && self.cartridge.is_mapped(desc);
            // Step packed `(vx_i8 << 8 | vy_i8)` velocity (scaled by `$0115`, skipped when `[base+0]`
            // bit 15 is set) with software coordinate border checks (`$0116..=$0119` or outer
            // `0..$A8`/`0..$68` selected by `[desc+0]` bits 8 and 9, dispatching `desc+0` with
            // `R2 = edge 0..3` and `R3 = out-of-bounds coord`) and `[base + 6]` step/timer
            // countdowns on EXEC's 20 Hz tick for active objects (`desc != 0`), including invisible
            // timer objects whose `(x_fp, y_fp)` are zero (e.g. Shark! Shark! OBJ6). When
            // `[base + 6]` decrements to `0`, fire `desc + 2` without clobbering `[base + 4]` or
            // `[base + 7]` (games such as Bump 'n' Jump and Q*bert store private state in
            // `[base + 7]`, and callbacks reload `[base + 6]` via `$031B` or clear `[base + 4]`
            // themselves).
            if !via_bus && self.exec_state.sub_tick == 0 && desc != 0 {
                if (attr & 0x8000) == 0 && vel != 0 {
                    let shift = Self::exec_velocity_shift(self.scratch_ram[0x15]);
                    let dx = i32::from((vel >> 8) as u8 as i8) << shift;
                    let dy = i32::from((vel & 0xFF) as u8 as i8) << shift;
                    if use_exec_gram {
                        let desc_w0 = self.read(desc) & 0x03FF;
                        let bcb = exec::read_bidecle(|a| self.read(a), desc);
                        let (x_min, x_max_excl) = if (desc_w0 & 0x0100) != 0 {
                            (
                                i32::from(self.scratch_ram[0x17]) << 8,
                                (i32::from(self.scratch_ram[0x16]) + 1) << 8,
                            )
                        } else {
                            (0, 0xA800)
                        };
                        let (y_min, y_max_excl) = if (desc_w0 & 0x0200) != 0 {
                            (
                                i32::from(self.scratch_ram[0x19]) << 8,
                                (i32::from(self.scratch_ram[0x18]) + 1) << 8,
                            )
                        } else {
                            (0, 0x6800)
                        };
                        let mut border_hit: Option<(u16, u16)> = None;
                        if dx != 0 {
                            let new_x = i32::from(x_fp) + dx;
                            if dx > 0 && new_x >= x_max_excl {
                                border_hit = Some((0, new_x as u16));
                            } else if dx < 0 && new_x < x_min {
                                border_hit = Some((1, new_x as u16));
                            } else {
                                x_fp = new_x as u16;
                                self.system_ram[base + 2] = x_fp;
                            }
                        }
                        if dy != 0 {
                            let new_y = i32::from(y_fp) + dy;
                            if dy > 0 && new_y >= y_max_excl {
                                if border_hit.is_none() {
                                    border_hit = Some((2, new_y as u16));
                                }
                            } else if dy < 0 && new_y < y_min {
                                if border_hit.is_none() {
                                    border_hit = Some((3, new_y as u16));
                                }
                            } else {
                                y_fp = new_y as u16;
                                self.system_ram[base + 3] = y_fp;
                            }
                        }
                        if let Some((edge, coord)) = border_hit
                            && bcb >= 0x4800
                            && self.cartridge.is_mapped(bcb)
                        {
                            self.exec_state.push_pending_obj_cb((
                                bcb,
                                m as u16,
                                0x031D + (m as u16) * 8,
                                edge,
                                coord,
                            ));
                        }
                    } else {
                        x_fp = (i32::from(x_fp) + dx) as u16;
                        y_fp = (i32::from(y_fp) + dy) as u16;
                        self.system_ram[base + 2] = x_fp;
                        self.system_ram[base + 3] = y_fp;
                    }
                }
                if (self.system_ram[base + 5] & 0x8000) != 0 {
                    // Preserve bits 14..0; note bit 15 is part of the 6-bit animation accumulator
                    // (`bits 15..10`) stepped below whenever `rate != 0 && num_frames > 1`.
                }
                // Step EXEC `[base + 5]` animation accumulator (`bits 15..10`), rate (`bits 9..4`),
                // and current frame index (`bits 3..0`) on EXEC's 20 Hz tick:
                // - `rate == 0`: static frame (no advance).
                // - `rate == 0x3F`: advance frame every 20 Hz tick (`acc = 0`).
                // - `1..=0x3E`: `acc += rate`; on overflow (`>= 64`), `acc -= 64` and `frame += 1`
                //   wrapping modulo `num_frames` (`[desc + 4] & 0x0F`).
                // Boundary-verified bit-for-bit against Bump 'n' Jump (`01F0 -> 7DF0 -> F9F0 ->
                // 75F1 ... -> 4DF6`, `03F0 -> 03F1`, `0300 -> C300 -> 8301`), Hard Hat, and
                // Shark! Shark!.
                if use_exec_gram {
                    let num_frames = self.read(desc.wrapping_add(4)) & 0x000F;
                    if num_frames > 1 {
                        let w5 = self.system_ram[base + 5];
                        let rate = (w5 >> 4) & 0x003F;
                        if rate != 0 {
                            let acc = (w5 >> 10) & 0x003F;
                            let mut frame = w5 & 0x000F;
                            let new_acc = if rate == 0x3F {
                                frame += 1;
                                if frame >= num_frames {
                                    frame = 0;
                                }
                                0
                            } else {
                                let sum = acc + rate;
                                if sum >= 64 {
                                    frame += 1;
                                    if frame >= num_frames {
                                        frame = 0;
                                    }
                                    sum - 64
                                } else {
                                    sum
                                }
                            };
                            self.system_ram[base + 5] = (new_acc << 10) | (rate << 4) | frame;
                        }
                    }
                }
                let steps = self.system_ram[base + 6];
                if steps > 0 {
                    let rem = steps - 1;
                    self.system_ram[base + 6] = rem;
                    if rem == 0 && use_exec_gram {
                        let cb = exec::read_bidecle(|a| self.read(a), desc.wrapping_add(2));
                        if cb >= 0x4800 && self.cartridge.is_mapped(cb) {
                            self.exec_state.push_pending_obj_cb((
                                cb,
                                m as u16,
                                0x031D + (m as u16) * 8,
                                0,
                                0,
                            ));
                        }
                    }
                }
            }
            if attr != 0 && (x_fp | y_fp) != 0 {
                let x = (x_fp >> 8) & 0x00FF;
                let y = (y_fp >> 8) & 0x007F;

                // Dispatch EXEC descriptor hardware collision callbacks on EXEC's 20 Hz tick from
                // STIC hardware collision latches (`$0018..=$001F`), then clear the latch. (Screen
                // boundary callbacks at `desc + 0` are software coordinate checks handled during
                // velocity integration above, not STIC bit 9.)
                // - `desc + 6` rule header: bit 0 (`1`) indicates a background-collision bidecle
                //   (STIC bit 8, `$0100`) at `desc + 7..8`, followed by `(rule_val & !1) / 2`
                //   MOB-to-MOB pairs starting at `desc + 9` (or `desc + 7` when bit 0 is `0`).
                // - Each MOB-to-MOB pair `(w_lo, w_hi)` encodes the 3-bit target MOB index `0..7`
                //   across `bit2 = (w_lo >> 8) & 1`, `bit1 = (w_lo >> 9) & 1`, `bit0 = (w_hi >> 8) & 1`
                //   and the 16-bit callback in `(w_lo & $FF) | ((w_hi & $FF) << 8)`, dispatched
                //   with `(R0 = m, R1 = obj_m, R2 = desc, R3 = target_bit, R4 = cb, $031B = obj_m)`.
                //   Boundary-verified against Bump 'n' Jump and Shark! Shark!.
                if !via_bus && self.exec_state.sub_tick == 0 && use_exec_gram && x != 0 {
                    let coll = self.stic.regs[0x18 + m] & 0x03FF;
                    if coll != 0 {
                        let rule_val = self.read(desc.wrapping_add(6));
                        if rule_val > 0 && rule_val <= 33 {
                            let has_bg = (rule_val & 1) != 0;
                            if has_bg && (coll & 0x0100) != 0 {
                                let bg_cb =
                                    exec::read_bidecle(|a| self.read(a), desc.wrapping_add(7));
                                if bg_cb >= 0x4800 && self.cartridge.is_mapped(bg_cb) {
                                    self.exec_state.push_pending_obj_cb((
                                        bg_cb,
                                        m as u16,
                                        0x031D + (m as u16) * 8,
                                        bg_cb,
                                        8,
                                    ));
                                }
                            }
                            let pairs = usize::from((rule_val & !1) / 2);
                            let pair_base = desc.wrapping_add(if has_bg { 9 } else { 7 });
                            for i in 0..pairs {
                                let a = pair_base.wrapping_add((i as u16) * 2);
                                let w_lo = self.read(a);
                                let w_hi = self.read(a.wrapping_add(1));
                                let target_bit = (((w_lo >> 8) & 1) << 2)
                                    | (((w_lo >> 9) & 1) << 1)
                                    | ((w_hi >> 8) & 1);
                                if (coll & (1u16 << target_bit)) != 0 {
                                    let cb = (w_lo & 0x00FF) | ((w_hi & 0x00FF) << 8);
                                    if cb >= 0x4800 && self.cartridge.is_mapped(cb) {
                                        self.exec_state.push_pending_obj_cb((
                                            cb,
                                            m as u16,
                                            0x031D + (m as u16) * 8,
                                            desc,
                                            target_bit,
                                        ));
                                    }
                                }
                            }
                        }
                    }
                }
                if !via_bus && self.exec_state.sub_tick == 0 && has_mob_pics {
                    self.stic.regs[0x18 + m] = 0;
                }

                let (x_reg, y_reg, a_reg) = if use_exec_gram {
                    let num_frames = self.read(desc.wrapping_add(4)) & 0x000F;
                    let pic_idx = self.read(desc.wrapping_add(5)) & 0x00FF;
                    let is_double_res = (attr & 0x0040) != 0;
                    let cur_frame = self.system_ram[base + 5] & 0x000F;
                    let frame_off = if num_frames > 1 {
                        (cur_frame % num_frames) * if is_double_res { 2 } else { 1 }
                    } else {
                        0
                    };
                    let src = mob_base.wrapping_add(pic_idx.wrapping_add(frame_off) * 8);
                    // Cartridge header `$5014..=$501B` specifies each MOB's GRAM byte offset
                    // (`card * 8`, e.g., `1F0..180` in BurgerTime, `190..1F0` with shared slot
                    // `1C0` in Frogger, `0F0..080` in Astrosmash, single-res `1E8`/`1E0` in
                    // Night Stalker).
                    let card = live_hdr.mob_gram_card(m);
                    let copy_bytes = if is_double_res { 16usize } else { 8usize };
                    if x != 0 && self.cartridge.is_mapped(src) {
                        for i in 0..copy_bytes {
                            let dst = (card * 8 + i) & 0x01FF;
                            if let Some(w) = self.cartridge.read(src.wrapping_add(i as u16)) {
                                self.gram[dst] = (w & 0x00FF) as u8;
                            }
                        }
                    }
                    // EXEC `[base+0]` attribute mapping (verified bit-for-bit across Popeye,
                    // AD&D, Armor Battle, BurgerTime, Lock 'N' Chase, Shark! Shark!, Night
                    // Stalker, and Frogger):
                    //   bit 13 ($2000) -> STIC X XSIZE  ($0400)
                    //   bit 12 ($1000) -> STIC X VIS    ($0200)
                    //   bit 11 ($0800) -> STIC X INTR   ($0100)
                    //   bit 10 ($0400) -> STIC Y YFLIP  ($0800)
                    //   bit  9 ($0200) -> STIC Y XFLIP  ($0400)
                    //   bit  8 ($0100) -> STIC Y YSIZE4 ($0200)
                    //   bit  7 ($0080) -> STIC Y YSIZE2 ($0100)
                    //   bit  6 ($0040) -> STIC Y YRES   ($0080)
                    //   bit  5 ($0020) -> STIC A PRIO   ($2000)
                    //   bit  4 ($0010) -> STIC A FG[3]  ($1000)
                    //   bits 2..0      -> STIC A FG[2:0]
                    let xsize = if (attr & 0x2000) != 0 { 0x0400 } else { 0 };
                    let vis = if (attr & 0x1000) != 0 { 0x0200 } else { 0 };
                    let intr = if (attr & 0x0800) != 0 { 0x0100 } else { 0 };
                    let xr = if x != 0 && desc != 0 { x | xsize | vis | intr } else { 0 };

                    let mut yr = y;
                    if is_double_res {
                        yr |= 0x0080; // YRES
                    }
                    if (attr & 0x0080) != 0 {
                        yr |= 0x0100; // YSIZE2
                    }
                    if (attr & 0x0100) != 0 {
                        yr |= 0x0200; // YSIZE4
                    }
                    if (attr & 0x0200) != 0 {
                        yr |= 0x0400; // XFLIP
                    }
                    if (attr & 0x0400) != 0 {
                        yr |= 0x0800; // YFLIP
                    }

                    let fg_lo = attr & 0x0007;
                    let fg_hi = if (attr & 0x0010) != 0 { 0x1000 } else { 0 };
                    let prio = if (attr & 0x0020) != 0 { 0x2000 } else { 0 };
                    let ar = prio | fg_hi | 0x0800 | ((card as u16) << 3) | fg_lo;
                    (xr, yr, ar)
                } else {
                    let ar = if (attr & 0x0800) != 0 { attr & 0x19FF } else { attr & 0x1FFF };
                    let xr = if x != 0 && desc != 0 { x | 0x0200 | (attr & 0x0100) } else { 0 };
                    let mut yr = y;
                    if (attr & 0x0080) != 0 {
                        yr |= 0x0080;
                    }
                    if (attr & 0x0200) != 0 {
                        yr |= 0x0400;
                    }
                    if (attr & 0x0400) != 0 {
                        yr |= 0x0800;
                    }
                    (xr, yr, ar)
                };
                if via_bus {
                    self.write(m as u16, x_reg);
                    self.write(8 + m as u16, y_reg);
                    self.write(16 + m as u16, a_reg);
                    self.write(24 + m as u16, 0);
                } else {
                    self.stic.write(m as u16, x_reg, true);
                    self.stic.write(8 + m as u16, y_reg, true);
                    self.stic.write(16 + m as u16, a_reg, true);
                }
            } else if via_bus {
                self.write(m as u16, 0);
                self.write(8 + m as u16, 0);
                self.write(16 + m as u16, 0);
                self.write(24 + m as u16, 0);
            } else if has_mob_pics {
                // Hide disabled/zeroed EXEC-managed objects and always clear their STIC collision
                // latches during VBlank so stale collisions never fire when an object is re-enabled
                // later (e.g. Q*bert reappearing on the top cube after riding a flying disc).
                if use_exec_gram || desc == 0 {
                    self.stic.write(m as u16, 0, true);
                }
                self.stic.regs[0x18 + m] = 0;
            }
        }
    }

    /// Pops the next queued EXEC object callback whose owner object (`r0`) is still active
    /// (`[base + 1] != 0`), skipping objects deactivated by an earlier callback on the same frame.
    fn pop_active_obj_cb(&mut self) -> Option<(u16, u16, u16, u16, u16)> {
        while let Some(ev) = self.exec_state.pop_pending_obj_cb() {
            let m = usize::from(ev.1);
            if m < 8 && self.system_ram[0x011D + m * 8 + 1] != 0 {
                return Some(ev);
            }
        }
        None
    }

    /// Writes a NUL-terminated ASCII string at `R1` to BACKTAB starting at `R4` with attribute
    /// word `R3` (`$1867` / `$186C`), preserving `R1` and all FG/BG attribute bits in `R3`, and
    /// returning the address immediately past the NUL terminator.
    fn exec_print_string_ptr(&mut self, cpu: &mut Cp1610) -> u16 {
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
            self.write(dst, (card << 3) | attr);
            dst = dst.wrapping_add(1);
        }
        cpu.r[4] = dst;
        src
    }

    /// Writes an inline NUL-terminated ASCII string starting at `R5` to BACKTAB starting at `R4`
    /// with attribute word `R3`, leaving `R5` pointing right after the NUL terminator (`$187B` /
    /// `$1871`).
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
            self.write(dst, (card << 3) | attr);
            dst = dst.wrapping_add(1);
        }
        cpu.r[5] = src;
        cpu.r[4] = dst;
    }

    /// Prints unsigned integer `R0` right-justified as `R1` decimal digits (`1..=5`) at BACKTAB
    /// `R4` with attribute `R3` (preserving `R4` and all FG/BG bits of `R3`).
    fn exec_print_number_right(&mut self, cpu: &mut Cp1610, zero_pad: bool) {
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
            self.write(start.wrapping_add(i as u16), (card << 3) | attr);
        }
    }

    /// Prints unsigned integer `R0` left-justified within `R1` cells (`1..=5`) at BACKTAB `R4`,
    /// preserving `R4`. Digits carry `R3 | $8000`; trailing cells are `0x0000` when
    /// `zero_trailing` is true (`$18C5` with `R3` bit 15 set) or `R3 & !$8000` (`$189E`/`$189F`).
    fn exec_print_number_left(&mut self, cpu: &mut Cp1610, zero_trailing: bool) {
        let val = cpu.r[0];
        let width = usize::from(cpu.r[1].clamp(1, 5));
        let attr = cpu.r[3];
        let start = cpu.r[4];
        let mut buf = [0u16; 5];
        let mut n = val;
        for slot in buf.iter_mut().take(width).rev() {
            *slot = n % 10;
            n /= 10;
        }
        let first_nz = buf[..width].iter().position(|&d| d != 0).unwrap_or(width.saturating_sub(1));
        let shown = &buf[first_nz..width];
        let digit_attr = attr | 0x8000;
        let pad_word = if zero_trailing { 0x0000 } else { attr & !0x8000 };
        for i in 0..width {
            let w = if i < shown.len() { ((16 + shown[i]) << 3) | digit_attr } else { pad_word };
            self.write(start.wrapping_add(i as u16), w);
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
    #[inline]
    fn fetch(&mut self, addr: u16) -> u16 {
        if addr >= 0x4000 {
            return self.cartridge.read(addr).unwrap_or(0xFFFF);
        }
        if (0x1000..=0x1FFF).contains(&addr) {
            return self.exec_rom[usize::from(addr - 0x1000)] & 0x03FF;
        }
        self.read(addr)
    }

    #[inline]
    fn read(&mut self, addr: u16) -> u16 {
        if addr >= 0x4000 {
            return self.cartridge.read(addr).unwrap_or(0xFFFF);
        }
        let blanked = !self.stic.is_display_active();
        let stic_ok = self.in_vblank1 || blanked;
        let gram_ok = self.in_vblank || blanked;
        match addr {
            // STIC control registers are accessible during VBlank Period 1 (or while blanked).
            0x0000..=0x003F => self.stic.read(addr, stic_ok),
            0x0080..=0x0081 => self.ivoice.read(addr).unwrap_or(0xFFFF),
            0x0100..=0x01EF => u16::from(self.scratch_ram[usize::from(addr - 0x0100)]),
            0x01F0..=0x01FF => u16::from(self.psg.read((addr & 0x000F) as u8)),
            0x0200..=0x035F => self.system_ram[usize::from(addr - 0x0200)],
            0x1000..=0x1FFF => {
                if let Some(reads) = &mut self.exec_reads {
                    reads.push(addr);
                }
                self.exec_rom[usize::from(addr - 0x1000)] & 0x03FF
            }
            0x3000..=0x37FF => {
                if gram_ok {
                    u16::from(self.grom[usize::from(addr - 0x3000)])
                } else {
                    0xFFFF
                }
            }
            0x3800..=0x3FFF => {
                if gram_ok {
                    u16::from(self.gram[usize::from(addr & 0x01FF)])
                } else {
                    0xFFFF
                }
            }
            _ => self.cartridge.read(addr).unwrap_or(0xFFFF),
        }
    }

    fn write(&mut self, addr: u16, value: u16) {
        let blanked = !self.stic.is_display_active();
        let stic_ok = self.in_vblank1 || blanked;
        let gram_ok = self.in_vblank || blanked;
        if let Some(writes) = &mut self.port_writes
            && matches!(addr, 0x0000..=0x003F | 0x0080..=0x0081 | 0x01F0..=0x01FF | 0x3800..=0x3FFF)
        {
            writes.push((addr, value));
        }
        match addr {
            0x0000..=0x003F => self.stic.write(addr, value, stic_ok),
            0x0040..=0x005F => self.cartridge.write(addr, value),
            0x0080..=0x0081 => self.ivoice.write(addr, value),
            0x0100..=0x01EF => {
                self.scratch_ram[usize::from(addr - 0x0100)] = (value & 0x00FF) as u8;
            }
            0x01F0..=0x01FF => self.psg.write((addr & 0x000F) as u8, (value & 0x00FF) as u8),
            0x0200..=0x035F => self.system_ram[usize::from(addr - 0x0200)] = value,
            0x3800..=0x3FFF => {
                if gram_ok {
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
        if io.loading() {
            let hdr_base = self.exec_header_base();
            for m in 0..8usize {
                self.exec_state.header.mob_gram_offsets[m] =
                    self.peek(hdr_base.wrapping_add(0x14 + m as u16)) & 0x03FF;
            }
        }
        self.input.state(io);
        self.in_vblank1.state(io);
        self.in_vblank.state(io);
        self.total_cycles.state(io);
        self.audio_accum.state(io);
    }
}

/// Builds a single 8x8 GRAM card for the EXEC `$5008` / `$1F35` procedural card modes
/// (`cmd & 1 == 1` and `ext & 7 != 0`), derived from black-box input/output probing.
///
/// - `ext & 7 == 4`: 4x4 double-pixel bitmap (16 bits across `ext[9..3]` and `cmd[9..1]`).
/// - `ext & 1 == 1`: 14-bit diagonal/horizontal/vertical Huffman chain-code curve (`ext[9..2]`
///   followed by `cmd[6..1]`), with `cmd[9]` fill-left, `ext[1]` rot90 CW, `cmd[8]` rot180,
///   and `cmd[7]` invert.
/// - `ext & 3 == 2`: 10-bit horizontal/up/down Huffman chain-code curve (`ext[9..6]` followed
///   by `cmd[6..1]`), start row from bit-reversed `ext[5..3]` (and `cmd[8]` when zero), with
///   `cmd[9]` fill-up, `ext[2] == 0` (mode 2) rot90 CCW, and `cmd[7]` invert.
fn build_exec_procedural_gram_card(cmd: u16, ext: u16) -> [u8; 8] {
    let mut card = [0u8; 8];
    let mode = ext & 0x0007;

    if mode == 4 {
        let bits: u16 = ((ext >> 3) << 9) | (cmd >> 1);
        for pair in 0..4usize {
            let nibble = (bits >> ((3 - pair) * 4)) & 0x000F;
            let mut row = 0u8;
            if (nibble & 0x01) != 0 {
                row |= 0xC0;
            }
            if (nibble & 0x02) != 0 {
                row |= 0x30;
            }
            if (nibble & 0x04) != 0 {
                row |= 0x0C;
            }
            if (nibble & 0x08) != 0 {
                row |= 0x03;
            }
            card[pair * 2] = row;
            card[pair * 2 + 1] = row;
        }
        return card;
    }

    if (mode & 1) != 0 {
        // 14-bit diagonal / horizontal / vertical chain code.
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum Dir {
            Diag,
            Horiz,
            Vert,
        }
        let mut stream: u16 = ((ext & 0x03FC) << 4) | ((cmd >> 1) & 0x003F);
        let next_bit = |s: &mut u16| -> u16 {
            let b = (*s >> 13) & 1;
            *s = (*s << 1) & 0x3FFF;
            b
        };
        let rrc9 = |m: u8| -> u8 { if m == 0 { 0x80 } else { m >> 1 } };

        let mut y: i8 = -1;
        let mut mask: u8 = 0;
        let mut dir = Dir::Diag;
        for _ in 0..32 {
            if next_bit(&mut stream) != 0 {
                if dir == Dir::Diag {
                    dir = if next_bit(&mut stream) == 0 { Dir::Horiz } else { Dir::Vert };
                } else {
                    dir = Dir::Diag;
                }
            }
            match dir {
                Dir::Diag => {
                    mask = rrc9(mask);
                    y += 1;
                }
                Dir::Horiz => {
                    mask = rrc9(mask);
                }
                Dir::Vert => {
                    y += 1;
                }
            }
            if y >= 8 || (dir == Dir::Horiz && mask == 0 && stream == 0) {
                break;
            }
            if y >= 0 && mask != 0 {
                card[y as usize] ^= mask;
            }
        }

        if (cmd & 0x0200) != 0 {
            for row in &mut card {
                if *row != 0 {
                    let lsb = *row & row.wrapping_neg();
                    *row |= !(lsb.wrapping_sub(1));
                }
            }
        }
        if (ext & 0x0002) != 0 {
            let mut rot = [0u8; 8];
            for (r, slot) in rot.iter_mut().enumerate() {
                let mut out = 0u8;
                for (c, &src_row) in card.iter().enumerate() {
                    if ((src_row >> (7 - r)) & 1) != 0 {
                        out |= 1 << c;
                    }
                }
                *slot = out;
            }
            card = rot;
        }
        if (cmd & 0x0100) != 0 {
            card.reverse();
            for b in &mut card {
                *b = b.reverse_bits();
            }
        }
        if (cmd & 0x0080) != 0 {
            for b in &mut card {
                *b = !*b;
            }
        }
        return card;
    }

    // Modes 2 and 6 (`ext & 3 == 2`): 10-bit horizontal / up / down chain code.
    let n = (((ext >> 3) & 1) << 2) | (((ext >> 4) & 1) << 1) | ((ext >> 5) & 1);
    let mut y: u8 = if n == 0 { if (cmd & 0x0100) != 0 { 7 } else { 8 } } else { (n - 1) as u8 };
    let mut stream: u16 = (ext & 0x03C0) | ((cmd >> 1) & 0x003F);
    let next_bit = |s: &mut u16| -> u16 {
        let b = (*s >> 9) & 1;
        *s = (*s << 1) & 0x03FF;
        b
    };
    let mut dy: i8 = 0;
    let fill = (cmd & 0x0200) != 0;
    for step in 0..8usize {
        let mask = 1u8 << step;
        if step > 0 {
            if next_bit(&mut stream) != 0 {
                if dy == 0 {
                    dy = if next_bit(&mut stream) == 0 { -1 } else { 1 };
                } else {
                    dy = 0;
                }
            }
            y = (y as i8 + dy).rem_euclid(9) as u8;
        }
        if y < 8 {
            if fill {
                for row in &mut card[..=usize::from(y)] {
                    *row |= mask;
                }
            } else {
                card[usize::from(y)] |= mask;
            }
        }
    }

    if (ext & 0x0004) == 0 {
        // Mode 2: 90-degree counter-clockwise rotation `(x, y) -> (y, 7 - x)`.
        let mut rot = [0u8; 8];
        for (r, slot) in rot.iter_mut().enumerate() {
            let mut out = 0u8;
            for (c, &src_row) in card.iter().enumerate() {
                if ((src_row >> r) & 1) != 0 {
                    out |= 0x80 >> c;
                }
            }
            *slot = out;
        }
        card = rot;
    }
    if (cmd & 0x0080) != 0 {
        for b in &mut card {
            *b = !*b;
        }
    }
    card
}
