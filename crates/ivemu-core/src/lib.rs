//! The Intellivision as a library.
//!
//! Every mode of the one binary (standalone, `--core`, the C API, libretro, and WebAssembly)
//! uses this core through emuforge's shared interface, and so do the lab and the tests.
//! The core has no window, sound device, gamepad, clock, or file dialog: a mode supplies input
//! and presents the rendered video and audio. The same settings, cartridge, and input produce
//! bit-identical output on every machine.
//!
//! Written from scratch under MPL-2.0 from General Instrument's CP-1600 / AY-3-8910 / SP0256
//! manuals and public Intellivision hardware documentation (`ATTRIBUTION.md`). Includes our own
//! open-source EXEC and 256-card GROM replacements so no proprietary BIOS file is required.
#![forbid(unsafe_code)]

pub mod bus;
pub mod cartridge;
pub mod exec;
pub mod exec_sound;
pub mod grom;
pub mod input;
pub mod ivoice;
pub mod lab;
pub mod palette;
pub mod stic;

use forge_state::{StateIo, Stateful};
use iv_cp1610::Cp1610;

pub use bus::{AUDIO_RATE, Bus};
pub use cartridge::{Cartridge, Error};
pub use input::{Controller, Disc, Input};
pub use stic::{HEIGHT, Region, WIDTH};

/// Current savestate format version for [`Console`].
pub const STATE_VERSION: u32 = 2;

/// Power-on settings that affect deterministic execution.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    /// Video region (NTSC 60 Hz or PAL 50 Hz).
    pub region: Region,
    /// Initial byte value written to RAM at power-on.
    pub ram_fill: u8,
    /// Whether the Intellivoice speech module is attached.
    pub intellivoice: bool,
}

impl Settings {
    /// Default console settings (NTSC, zeroed RAM, Intellivoice attached).
    #[must_use]
    pub const fn standard() -> Self {
        Self { region: Region::Ntsc, ram_fill: 0, intellivoice: true }
    }
}

/// An Intellivision console running a loaded cartridge.
#[derive(Clone, Debug)]
pub struct Console {
    /// CP1610 16-bit microprocessor.
    pub cpu: Cp1610,
    /// System bus (memory, STIC, AY-3-8914 PSG, Intellivoice, cartridge, EXEC).
    pub bus: Bus,
    settings: Settings,
}

impl Console {
    /// Powers on the console with a cartridge file (`.int`, `.bin`, `.rom`, or `.zip`) and our
    /// built-in EXEC and GROM replacements.
    ///
    /// # Errors
    /// Returns [`Error`] if `file` is not a valid Intellivision cartridge.
    pub fn load(file: &[u8], settings: &Settings) -> Result<Self, Error> {
        let cart = Cartridge::load(file)?;
        Ok(Self::from_cartridge(cart, settings))
    }

    /// Powers on the console from an already-loaded [`Cartridge`].
    #[must_use]
    pub fn from_cartridge(cartridge: Cartridge, settings: &Settings) -> Self {
        let mut bus = Bus::new(cartridge, settings.region, settings.ram_fill);
        bus.ivoice.enabled = settings.intellivoice;
        Self { cpu: Cp1610::new(), bus, settings: *settings }
    }

    /// Returns the settings used to power on this console.
    #[must_use]
    pub fn settings(&self) -> Settings {
        self.settings
    }

    /// Returns the loaded cartridge.
    #[must_use]
    pub fn cartridge(&self) -> &Cartridge {
        &self.bus.cartridge
    }

    /// Resets the console (CPU, RAM, STIC, PSG, Intellivoice, and EXEC).
    pub fn reset(&mut self) {
        self.cpu.reset();
        self.bus.reset_hardware();
        self.bus.ivoice.enabled = self.settings.intellivoice;
    }

    /// Advances the console by one complete video frame (`14,934` NTSC or `19,968` PAL CPU cycles),
    /// rendering the STIC framebuffer and generating stereo 48 kHz audio samples.
    pub fn run_frame(&mut self, input: Input) {
        self.bus.clear_audio();
        self.bus.input = input;
        self.bus.sync_input();

        let frame_cycles = self.bus.stic.region.cycles_per_frame();
        let vblank1_cycles = self.bus.stic.region.vblank1_cycles();
        let vblank_cycles = self.bus.stic.region.vblank_cycles();

        // Phase 1a: VBlank Period 1 (SR1/INTRM asserted, STIC registers & GRAM/GROM accessible).
        self.bus.in_vblank1 = true;
        self.bus.in_vblank = true;
        self.bus.stic.start_vblank();
        let mut elapsed: u32 = 0;
        while elapsed < vblank1_cycles {
            let cyc = self.step_one();
            elapsed += cyc;
        }
        self.bus.in_vblank1 = false;

        // Phase 1b: VBlank Period 2 (STIC registers locked; GRAM/GROM & SR1 still open).
        while elapsed < vblank_cycles {
            let cyc = self.step_one();
            elapsed += cyc;
        }

        // End of VBlank: latch STIC registers & render active display.
        self.bus.stic.end_vblank();
        self.bus.in_vblank = false;

        // Phase 2: Active display period (STIC renders frame; CPU runs remainder of frame).
        while elapsed < frame_cycles {
            let cyc = self.step_one();
            elapsed += cyc;
        }

        self.bus.render_stic_frame();
    }

    /// Runs one frame while invoking `hook` before every CPU instruction (for `ivemu-dev`
    /// tracing and `forge-firmware` boundary comparison).
    pub fn run_frame_stepped(&mut self, input: Input, hook: &mut dyn FnMut(&Cp1610, &Bus)) {
        self.bus.clear_audio();
        self.bus.input = input;
        self.bus.sync_input();

        let frame_cycles = self.bus.stic.region.cycles_per_frame();
        let vblank1_cycles = self.bus.stic.region.vblank1_cycles();
        let vblank_cycles = self.bus.stic.region.vblank_cycles();

        self.bus.in_vblank1 = true;
        self.bus.in_vblank = true;
        self.bus.stic.start_vblank();
        let mut elapsed: u32 = 0;
        while elapsed < vblank1_cycles {
            hook(&self.cpu, &self.bus);
            let cyc = self.step_one();
            elapsed += cyc;
        }
        self.bus.in_vblank1 = false;

        while elapsed < vblank_cycles {
            hook(&self.cpu, &self.bus);
            let cyc = self.step_one();
            elapsed += cyc;
        }

        self.bus.stic.end_vblank();
        self.bus.in_vblank = false;

        while elapsed < frame_cycles {
            hook(&self.cpu, &self.bus);
            let cyc = self.step_one();
            elapsed += cyc;
        }

        self.bus.render_stic_frame();
    }

    /// Executes a single CP1610 instruction (or built-in EXEC trap) and clocks audio.
    #[inline]
    pub fn step_one(&mut self) -> u32 {
        let cyc = if let Some(trap_cyc) = self.bus.try_exec_trap(&mut self.cpu) {
            trap_cyc
        } else {
            self.cpu.step(&mut self.bus)
        };
        self.bus.total_cycles += u64::from(cyc);
        self.bus.tick_audio(cyc);
        cyc
    }

    /// Starts a frame for cycle-stepped driving (`forge-firmware`), returning `(vblank_end, frame_end)`
    /// cycle timestamps.
    pub fn begin_frame(&mut self, input: Input) -> (u64, u64) {
        self.bus.clear_audio();
        self.bus.input = input;
        self.bus.sync_input();
        self.bus.in_vblank1 = true;
        self.bus.in_vblank = true;
        self.bus.stic.start_vblank();
        let start = self.bus.total_cycles;
        let vblank_end = start + u64::from(self.bus.stic.region.vblank_cycles());
        let frame_end = start + u64::from(self.bus.stic.region.cycles_per_frame());
        (vblank_end, frame_end)
    }

    /// Advances one instruction within a frame started by [`Console::begin_frame`], transitioning
    /// out of VBlank once `total_cycles >= vblank_end`. Returns `true` if a hardware VBlank
    /// interrupt was taken on this step.
    pub fn step_in_frame(&mut self, vblank_end: u64) -> bool {
        let vblank2_len =
            u64::from(self.bus.stic.region.vblank_cycles() - self.bus.stic.region.vblank1_cycles());
        if self.bus.in_vblank1 && self.bus.total_cycles >= vblank_end.saturating_sub(vblank2_len) {
            self.bus.in_vblank1 = false;
        }
        if self.bus.in_vblank && self.bus.total_cycles >= vblank_end {
            self.bus.stic.end_vblank();
            self.bus.in_vblank = false;
        }
        let was_pending = self.bus.stic.irq_pending;
        self.step_one();
        was_pending && !self.bus.stic.irq_pending
    }

    /// Finishes a frame started by [`Console::begin_frame`], rendering the STIC framebuffer.
    pub fn end_frame(&mut self) {
        self.bus.in_vblank1 = false;
        if self.bus.in_vblank {
            self.bus.stic.end_vblank();
            self.bus.in_vblank = false;
        }
        self.bus.render_stic_frame();
    }

    /// Returns the most recently rendered `RGBA8` framebuffer (`WIDTH * HEIGHT * 4` bytes).
    #[must_use]
    pub fn framebuffer(&self) -> &[u8] {
        self.bus.stic.framebuffer()
    }

    /// Returns the most recently rendered `RGB8` picture (`WIDTH * HEIGHT * 3` bytes), for the lab.
    #[must_use]
    pub fn picture_rgb(&self) -> Vec<u8> {
        let fb = self.bus.stic.framebuffer();
        let mut rgb = Vec::with_capacity(WIDTH * HEIGHT * 3);
        for px in fb.as_chunks::<4>().0 {
            rgb.extend_from_slice(&px[..3]);
        }
        rgb
    }

    /// Nominal video frame rate in Hz for the active region.
    #[must_use]
    pub fn frame_rate(&self) -> f64 {
        self.bus.stic.region.cpu_hz() / f64::from(self.bus.stic.region.cycles_per_frame())
    }

    /// Returns the stereo `i16` audio samples produced during the most recent frame (`AUDIO_RATE` Hz).
    #[must_use]
    pub fn audio_samples(&self) -> &[i16] {
        self.bus.audio_samples()
    }

    /// Saves the complete machine state to a versioned byte vector.
    #[must_use]
    pub fn save_state(&mut self) -> Vec<u8> {
        let mut io = StateIo::save();
        io.section(*b"IVEM", STATE_VERSION, |io, _| {
            self.state(io);
        });
        io.into_bytes()
    }

    /// Restores machine state from bytes produced by [`Console::save_state`].
    ///
    /// # Errors
    /// Returns a human-readable error if the state is corrupt or incompatible.
    pub fn load_state(&mut self, bytes: &[u8]) -> Result<(), String> {
        let mut probe = self.clone();
        let mut io = StateIo::load(bytes.to_vec());
        io.section(*b"IVEM", STATE_VERSION, |io, _| {
            probe.state(io);
        });
        if let Some(why) = io.failed() {
            return Err(why.to_string());
        }
        *self = probe;
        self.bus.render_stic_frame();
        Ok(())
    }
}

impl Stateful for Console {
    fn state(&mut self, io: &mut StateIo) {
        self.cpu.state(io);
        self.bus.state(io);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a tiny valid 4K cartridge that hooks $500C bit 7, enables display, writes a bright
    /// border and a card to BACKTAB, installs an ISR at $0100/$0101, and loops forever.
    fn minimal_takeover_cart() -> Vec<u8> {
        let mut words = vec![0u16; 4096];
        // $5000..$500B: header bidecles
        words[0x0004] = 0x20; // start lo = $5020
        words[0x0005] = 0x50; // start hi = $50
        words[0x000A] = 0x14; // title lo = $5014
        words[0x000B] = 0x50; // title hi = $50
        words[0x000C] = 0x03C0; // bit 7 = run code after title NUL!
        // $5014: year=82, "TEST\0"
        words[0x0014] = 82;
        words[0x0015] = u16::from(b'T');
        words[0x0016] = u16::from(b'E');
        words[0x0017] = u16::from(b'S');
        words[0x0018] = u16::from(b'T');
        words[0x0019] = 0;
        // $501A: code immediately after title NUL:
        // Install ISR at $5030 into $0100/$0101, write 'A' (card 33, yellow=6) to BACKTAB $0200,
        // EIS, infinite loop.
        let code: [u16; 16] = [
            0x02B8,
            0x0030, // MVII #$30, R0
            0x0240,
            0x0100, // MVO R0, $0100
            0x02B8,
            0x0050, // MVII #$50, R0
            0x0240,
            0x0101, // MVO R0, $0101
            0x02B8,
            (33 << 3) | 6, // MVII #(33<<3)|6, R0
            0x0240,
            0x0200, // MVO R0, $0200 (BACKTAB[0])
            0x0002, // EIS
            0x0220,
            0x0001, // B $ (infinite loop: PC - 1 - 1)
            0x0034, // NOP
        ];
        words[0x001A..0x001A + code.len()].copy_from_slice(&code);

        // $5030: ISR: write $0020 (display enable), write border=2 (Red), return via JR R5 ($1014)
        let isr: [u16; 7] = [
            0x02B8, 0x0002, // MVII #2, R0
            0x0240, 0x002C, // MVO R0, $002C (Red border)
            0x0240, 0x0020, // MVO R0, $0020 (Enable display)
            0x00AF, // JR R5
        ];
        words[0x0030..0x0030 + isr.len()].copy_from_slice(&isr);

        let mut bytes = Vec::with_capacity(words.len() * 2);
        for w in words {
            bytes.extend_from_slice(&w.to_be_bytes());
        }
        bytes
    }

    #[test]
    fn takeover_cartridge_boots_enables_display_and_roundtrips_savestate_deterministically() {
        let rom = minimal_takeover_cart();
        let settings = Settings::standard();
        let mut a = Console::load(&rom, &settings).unwrap();
        let mut b = Console::load(&rom, &settings).unwrap();

        for _ in 0..5 {
            a.run_frame(Input::default());
            b.run_frame(Input::default());
        }

        assert_eq!(a.framebuffer(), b.framebuffer());
        assert_eq!(a.audio_samples(), b.audio_samples());
        // Border should be Red (palette index 2).
        assert_eq!(&a.framebuffer()[0..4], &palette::rgba(2));
        // BACKTAB[0] should hold our card.
        assert_eq!(a.bus.system_ram[0], (33 << 3) | 6);

        // Savestate roundtrip determinism check.
        let snap = a.save_state();
        for _ in 0..5 {
            a.run_frame(Input::default());
        }
        b.load_state(&snap).unwrap();
        for _ in 0..5 {
            b.run_frame(Input::default());
        }
        assert_eq!(a.framebuffer(), b.framebuffer());
        assert_eq!(a.audio_samples(), b.audio_samples());
    }

    #[test]
    fn post_title_hook_addi_3_skips_title_screen_to_main() {
        let mut words = vec![0u16; 4096];
        words[0x0004] = 0x30; // MAIN = $5030
        words[0x0005] = 0x50;
        words[0x000A] = 0x14; // title = $5014
        words[0x000B] = 0x50;
        words[0x000C] = 0x0080; // bit 7 = post-title hook
        words[0x0014] = 82;
        words[0x0015] = u16::from(b'S');
        words[0x0016] = 0;
        // $5017: ADDI #3, R5; JR R5 (skips EXEC title screen -> MAIN at $5030)
        words[0x0017] = 0x02FD;
        words[0x0018] = 0x0003;
        words[0x0019] = 0x00AF;
        // $5030 (MAIN): MVII #$00AA, R0; MVO R0, $0200; JR R5
        words[0x0030] = 0x02B8;
        words[0x0031] = 0x00AA;
        words[0x0032] = 0x0240;
        words[0x0033] = 0x0200;
        words[0x0034] = 0x00AF;

        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
        let mut c = Console::load(&bytes, &Settings::standard()).unwrap();
        c.run_frame(Input::default());
        assert_eq!(c.bus.exec_state.phase, exec::ExecPhase::RunningGame);
        assert_eq!(c.bus.system_ram[0], 0x00AA);
    }

    #[test]
    fn blanked_display_allows_gram_writes_outside_vblank() {
        let rom = minimal_takeover_cart();
        let mut c = Console::load(&rom, &Settings::standard()).unwrap();
        // Before display is enabled, GRAM writes succeed even with in_vblank = false.
        c.bus.in_vblank = false;
        assert!(!c.bus.stic.is_display_active());
        use iv_cp1610::Bus as _;
        c.bus.write(0x3800, 0x5A);
        assert_eq!(c.bus.read(0x3800), 0x5A);
        // Once display is enabled for the frame, active-display GRAM writes outside VBlank are ignored.
        c.bus.stic.write(0x20, 0, true);
        c.bus.stic.end_vblank();
        assert!(c.bus.stic.is_display_active());
        c.bus.write(0x3800, 0xA5);
        assert_eq!(c.bus.gram[0], 0x5A);
    }

    #[test]
    fn exec_save_restore_17c1_preserves_r1_to_r4_on_single_pulr_r7() {
        let mut words = vec![0u16; 4096];
        words[0x0004] = 0x30; // MAIN = $5030
        words[0x0005] = 0x50;
        words[0x000A] = 0x14;
        words[0x000B] = 0x50;
        words[0x000C] = 0x0080;
        words[0x0014] = 82;
        words[0x0015] = u16::from(b'T');
        words[0x0016] = 0;
        // Skip title -> MAIN ($5030)
        words[0x0017] = 0x02FD;
        words[0x0018] = 0x0003;
        words[0x0019] = 0x00AF;

        // $5030 (MAIN): load R1=$11, R2=$22, R3=$33, R4=$44; JSR R5, $5050; store R1..R4 into
        // $0200..$0203; JR R5.
        let main_code: [u16; 21] = [
            0x02B9, 0x0011, // MVII #$11, R1
            0x02BA, 0x0022, // MVII #$22, R2
            0x02BB, 0x0033, // MVII #$33, R3
            0x02BC, 0x0044, // MVII #$44, R4
            0x0004, 0x0150, 0x0050, // JSR R5, $5050
            0x0241, 0x0200, // MVO R1, $0200
            0x0242, 0x0201, // MVO R2, $0201
            0x0243, 0x0202, // MVO R3, $0202
            0x0244, 0x0203, // MVO R4, $0203
            0x00AF, // JR R5
            0x0034,
        ];
        words[0x0030..0x0030 + main_code.len()].copy_from_slice(&main_code);

        // $5050 (subroutine using $17C1): PSHR R5; JSR R5, $17C1; clobber R1..R4; PULR R7!
        let sub_code: [u16; 13] = [
            0x0275, // PSHR R5
            0x0004, 0x0114, 0x03C1, // JSR R5, $17C1
            0x02B9, 0x0099, // MVII #$99, R1
            0x02BA, 0x0088, // MVII #$88, R2
            0x02BB, 0x0077, // MVII #$77, R3
            0x02BC, 0x0066, // MVII #$66, R4
            0x02B7, // PULR R7 (returns through $1FF4 restore epilogue!)
        ];
        words[0x0050..0x0050 + sub_code.len()].copy_from_slice(&sub_code);

        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
        let mut c = Console::load(&bytes, &Settings::standard()).unwrap();
        c.run_frame(Input::default());
        assert_eq!(c.bus.system_ram[0], 0x0011);
        assert_eq!(c.bus.system_ram[1], 0x0022);
        assert_eq!(c.bus.system_ram[2], 0x0033);
        assert_eq!(c.bus.system_ram[3], 0x0044);
    }

    #[test]
    fn exec_gram_script_and_process_table_run_on_boot() {
        let mut words = vec![0u16; 4096];
        words[0x0002] = 0x60; // proc table = $5060
        words[0x0003] = 0x50;
        words[0x0004] = 0x30; // MAIN = $5030
        words[0x0005] = 0x50;
        words[0x0006] = 0x80; // bg_pic_base = $5080
        words[0x0007] = 0x50;
        words[0x0008] = 0x50; // gram_pic_base = $5050
        words[0x0009] = 0x50;
        words[0x000A] = 0x14; // title = $5014
        words[0x000B] = 0x50;
        words[0x000C] = 0x0080;
        words[0x0014] = 82;
        words[0x0015] = u16::from(b'G');
        words[0x0016] = 0;
        words[0x0017] = 0x02FD;
        words[0x0018] = 0x0003;
        words[0x0019] = 0x00AF;

        // $5030 (MAIN): return immediately to EXEC_MAIN_LOOP.
        words[0x0030] = 0x00AF;

        // $5050 (gram_pic_base): N=3 cards:
        //   GRAM[0] = GROM[0] (blank via cmd=0001, ext=0010)
        //   GRAM[1] = bg+0 (cmd=0000)
        //   GRAM[2] = XFLIP(GRAM[1]) (cmd=0203, ext=0040)
        words[0x0050] = 0x0003;
        words[0x0051] = 0x0001;
        words[0x0052] = 0x0010;
        words[0x0053] = 0x0000;
        words[0x0054] = 0x0203;
        words[0x0055] = 0x0040;

        // $5060 (process_table): entry 0 -> $5070 every 1 tick (20 Hz), terminated by 0.
        words[0x0060] = 0x70;
        words[0x0061] = 0x50;
        words[0x0062] = 0x0001;
        words[0x0063] = 0x0000;

        // $5070 (periodic process): increment $0200 and return via PSHR R5 / PULR R7.
        words[0x0070] = 0x0275; // PSHR R5
        words[0x0071] = 0x0280; // MVI $0200, R0
        words[0x0072] = 0x0200;
        words[0x0073] = 0x0008; // INCR R0
        words[0x0074] = 0x0240; // MVO R0, $0200
        words[0x0075] = 0x0200;
        words[0x0076] = 0x02B7; // PULR R7

        // $5080 (bg+0): 8-byte pattern `0x81, 0x03, ...`
        words[0x0080] = 0x0080; // reversed = 0x01
        words[0x0081] = 0x0003; // reversed = 0xC0

        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
        let mut c = Console::load(&bytes, &Settings::standard()).unwrap();
        for _ in 0..10 {
            c.run_frame(Input::default());
        }
        // GRAM[0] blank, GRAM[1] = bg+0, GRAM[2] = bit-reversed GRAM[1].
        assert_eq!(c.bus.gram[0], 0x00);
        assert_eq!(c.bus.gram[8], 0x80);
        assert_eq!(c.bus.gram[9], 0x03);
        assert_eq!(c.bus.gram[16], 0x01);
        assert_eq!(c.bus.gram[17], 0xC0);
        // Periodic process should have fired at 20 Hz (~3 times in 10 frames).
        assert!(c.bus.system_ram[0] >= 2, "proc count = {}", c.bus.system_ram[0]);
    }

    #[test]
    fn exec_gram_builder_supports_grom_banks_rot90_and_invert() {
        let mut words = vec![0u16; 4096];
        words[0x0004] = 0x30; // MAIN = $5030
        words[0x0005] = 0x50;
        words[0x0006] = 0x80; // bg_pic_base = $5080
        words[0x0007] = 0x50;
        words[0x0008] = 0x50; // gram_pic_base = $5050
        words[0x0009] = 0x50;
        words[0x000A] = 0x14;
        words[0x000B] = 0x50;
        words[0x000C] = 0x0080;
        words[0x0014] = 82;
        words[0x0015] = u16::from(b'B');
        words[0x0016] = 0;
        words[0x0017] = 0x02FD; // ADDI #3, R5
        words[0x0018] = 0x0003;
        words[0x0019] = 0x00AF; // JR R5
        words[0x0030] = 0x00AF; // MAIN: JR R5

        // $5050 (gram_pic_base): N=6 cards:
        //   card 0: cmd=003F ext=0030 -> GROM[64 + 31 = 95] (solid block FF..FF)
        //   card 1: cmd=006B ext=0030 -> GROM[64 + 53 = 117] (bottom-left triangle)
        //   cards 2..4: cmd=0003 ext=0148 -> 3 sequential 90-deg CW rotations of GRAM[1..3]
        //   card 5: cmd=009B ext=0070 -> bitwise NOT of GROM[192 + 13 = 205] (mid horizontal bar)
        let tbl: [u16; 9] = [6, 0x003F, 0x0030, 0x006B, 0x0030, 0x0003, 0x0148, 0x009B, 0x0070];
        words[0x0050..0x0050 + tbl.len()].copy_from_slice(&tbl);

        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
        let mut c = Console::load(&bytes, &Settings::standard()).unwrap();
        c.run_frame(Input::default());

        assert_eq!(&c.bus.gram[0..8], &[0xFF; 8]);
        assert_eq!(&c.bus.gram[8..16], &[0x80, 0xC0, 0xE0, 0xF0, 0xF8, 0xFC, 0xFE, 0xFF]);
        assert_eq!(&c.bus.gram[16..24], &[0xFF, 0xFE, 0xFC, 0xF8, 0xF0, 0xE0, 0xC0, 0x80]);
        assert_eq!(&c.bus.gram[24..32], &[0xFF, 0x7F, 0x3F, 0x1F, 0x0F, 0x07, 0x03, 0x01]);
        assert_eq!(&c.bus.gram[32..40], &[0x01, 0x03, 0x07, 0x0F, 0x1F, 0x3F, 0x7F, 0xFF]);
        assert_eq!(&c.bus.gram[40..48], &[0xFF, 0xFF, 0xFF, 0x00, 0xFF, 0xFF, 0xFF, 0xFF]);
    }

    #[test]
    fn exec_sound_sfx_bytecode_and_1a83_follow_boundary_contracts() {
        let mut words = vec![0u16; 4096];
        words[0x0004] = 0x30;
        words[0x0005] = 0x50;
        words[0x000A] = 0x14;
        words[0x000B] = 0x50;
        words[0x000C] = 0x0080;
        words[0x0014] = 82;
        words[0x0015] = u16::from(b'S');
        words[0x0016] = 0;
        words[0x0017] = 0x02FD;
        words[0x0018] = 0x0003;
        words[0x0019] = 0x00AF;
        words[0x0030] = 0x00AF;

        // Place an SFX bytecode script at $5100:
        //   Set Tone A period=$0150, vol=$0D: w0 = (0x0D << 6) | 0x00 = 0x0340, w1 = 0x0150
        //   Set Mixer R8=$3E: w = (0x3E << 4) | 0x09 = 0x03E9
        //   End (0x00CF): clears sequencer state without silencing PSG.
        words[0x0100] = 0x0340;
        words[0x0101] = 0x0150;
        words[0x0102] = 0x03E9;
        words[0x0103] = 0x00CF;

        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
        let mut c = Console::load(&bytes, &Settings::standard()).unwrap();
        c.run_frame(Input::default());

        // Start SFX with priority $08.
        c.bus.exec_start_sfx(0x5100, 0x08, 0x00, false);
        assert_eq!(c.bus.scratch_ram[0x46], 0x08);
        assert_eq!(c.bus.scratch_ram[0x49], 0x0C);
        // Tick twice (initial 2-frame $0148 delay, then execute bytecode + End).
        c.bus.tick_exec_sound(&mut c.cpu);
        c.bus.tick_exec_sound(&mut c.cpu);
        // End (0xCF) clears sequencer state while leaving PSG registers latched.
        assert_eq!(c.bus.scratch_ram[0x46], 0x00);
        assert_eq!(c.bus.scratch_ram[0x49], 0x00);
        assert_eq!(c.bus.psg.read(0), 0x50);
        assert_eq!(c.bus.psg.read(4), 0x01);
        assert_eq!(c.bus.psg.read(8), 0x3E);
        assert_eq!(c.bus.psg.read(11), 0x0D);

        // $1A83 silences PSG without touching $0146/$0149/$014A.
        c.bus.scratch_ram[0x46] = 0x80;
        c.bus.scratch_ram[0x49] = 0x0C;
        c.bus.scratch_ram[0x4A] = 0x05;
        c.cpu.r[5] = 0x5030;
        c.cpu.set_pc(0x1A83);
        c.cpu.flag_i = false;
        assert!(c.bus.try_exec_trap(&mut c.cpu).is_some());
        assert_eq!(c.bus.psg.read(11), 0x00);
        assert_eq!(c.bus.psg.read(8), 0x38);
        assert_eq!(c.bus.scratch_ram[0x46], 0x80);
        assert_eq!(c.bus.scratch_ram[0x49], 0x0C);
        assert_eq!(c.bus.scratch_ram[0x4A], 0x05);
        assert_eq!(c.cpu.r[4], 0x01FE);
        assert_eq!(c.cpu.r[5], 0x0000);
    }

    #[test]
    fn exec_sound_sfx_envelope_enable_sweep_and_2cf_silence() {
        let mut words = vec![0u16; 4096];
        words[0x0004] = 0x30;
        words[0x0005] = 0x50;
        words[0x000A] = 0x14;
        words[0x000B] = 0x50;
        words[0x000C] = 0x0080;
        words[0x0014] = 82;
        words[0x0015] = u16::from(b'F');
        words[0x0016] = 0;
        words[0x0017] = 0x02FD;
        words[0x0018] = 0x0003;
        words[0x0019] = 0x00AF;
        words[0x0030] = 0x00AF;

        // Frogger-style SFX script at $5100:
        //   389 (R8=$38), 3B7 (R11..R13=$30), 3CC 222 (R3=$22, R7=$F2), 28B (R10=$0A),
        //   001 104 ($4B=$41 tone A sweep), 08F 001 (wait 2 frames), 2CF (end + silence PSG).
        let sfx: [u16; 10] = [0x389, 0x3B7, 0x3CC, 0x222, 0x28B, 0x001, 0x104, 0x08F, 0x001, 0x2CF];
        words[0x0100..0x0100 + sfx.len()].copy_from_slice(&sfx);

        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
        let mut c = Console::load(&bytes, &Settings::standard()).unwrap();
        c.run_frame(Input::default());

        c.bus.exec_start_sfx(0x5100, 0x80, 0, true);
        c.bus.tick_exec_sound(&mut c.cpu); // startup delay
        c.bus.tick_exec_sound(&mut c.cpu); // executes up to 08F 001 (wait 2)
        assert_eq!(c.bus.psg.read(3), 0x22);
        assert_eq!(c.bus.psg.read(7), 0xF2);
        assert_eq!(c.bus.psg.read(10), 0x0A);
        assert_eq!(c.bus.psg.read(11), 0x30);
        assert_eq!(c.bus.psg.read(12), 0x30);
        assert_eq!(c.bus.psg.read(13), 0x30);
        assert_eq!(c.bus.scratch_ram[0x4B], 0x41);

        c.bus.tick_exec_sound(&mut c.cpu); // wait countdown 2->1, sweeps R0 += $41
        assert_eq!(c.bus.psg.read(0), 0x41);
        c.bus.tick_exec_sound(&mut c.cpu); // wait expires -> executes 2CF (end + silence PSG)
        assert_eq!(c.bus.psg.read(11), 0x00);
        assert_eq!(c.bus.psg.read(12), 0x00);
        assert_eq!(c.bus.psg.read(13), 0x00);
        assert_eq!(c.bus.scratch_ram[0x49], 0x00);
    }

    #[test]
    fn exec_music_12tet_and_start_music_preserve_modulation_vars() {
        assert_eq!(exec_sound::note_to_psg_period(6), 0x025D);
        assert_eq!(exec_sound::note_to_psg_period(11), 0x01C5);
        assert_eq!(exec_sound::note_to_psg_period(14), 0x017D);
        assert_eq!(exec_sound::note_to_psg_period(16), 0x0153);
        assert_eq!(exec_sound::note_to_psg_period(18), 0x012E);
        assert_eq!(exec_sound::note_to_psg_period(19), 0x011D);
        assert_eq!(exec_sound::note_to_psg_period(21), 0x00FE);

        let rom = minimal_takeover_cart();
        let mut c = Console::load(&rom, &Settings::standard()).unwrap();
        c.bus.scratch_ram[0x4A] = 0x13;
        c.bus.scratch_ram[0x4B] = 0x42;
        c.bus.exec_start_music(0x5200, 0x06);
        assert_eq!(c.bus.scratch_ram[0x48], 0x02);
        assert_eq!(c.bus.scratch_ram[0x49], 0x06);
        assert_eq!(c.bus.scratch_ram[0x4A], 0x13);
        assert_eq!(c.bus.scratch_ram[0x4B], 0x42);
        assert_eq!(c.bus.system_ram[0x015F], 0x5200);
    }

    #[test]
    fn exec_math_and_object_index_routines_match_boundary_contracts() {
        let rom = minimal_takeover_cart();
        let mut c = Console::load(&rom, &Settings::standard()).unwrap();
        c.cpu.flag_i = false;

        // $1629: polar-to-Cartesian (speed=32, dir=2 = NE 45 deg -> 2*32*180/256 = 45 = 0x2D, vy = -45 = 0xD3).
        c.cpu.r[0] = 32;
        c.cpu.r[1] = 2;
        c.cpu.r[5] = 0x5030;
        c.cpu.set_pc(0x1629);
        assert!(c.bus.try_exec_trap(&mut c.cpu).is_some());
        assert_eq!(c.cpu.r[0], 0x2DD3);
        assert_eq!(c.cpu.r[1], 0x00D3);

        // $1DF8: signed divide with half-divisor rounding (7 / 4 -> (7+2)/4 = 2).
        c.cpu.r[1] = 7;
        c.cpu.r[2] = 4;
        c.cpu.r[5] = 0x5030;
        c.cpu.set_pc(0x1DF8);
        assert!(c.bus.try_exec_trap(&mut c.cpu).is_some());
        assert_eq!(c.cpu.r[0], 2);

        // $1E23: integer square root isqrt(200) = 14.
        c.cpu.r[1] = 200;
        c.cpu.r[5] = 0x5030;
        c.cpu.set_pc(0x1E23);
        assert!(c.bus.try_exec_trap(&mut c.cpu).is_some());
        assert_eq!(c.cpu.r[2], 14);

        // $198D & $1992: object index <-> record pointer roundtrip.
        c.cpu.r[0] = 5;
        c.cpu.r[5] = 0x5030;
        c.cpu.set_pc(0x198D);
        assert!(c.bus.try_exec_trap(&mut c.cpu).is_some());
        assert_eq!(c.cpu.r[1], 0x0345);
        c.cpu.r[5] = 0x5030;
        c.cpu.set_pc(0x1992);
        assert!(c.bus.try_exec_trap(&mut c.cpu).is_some());
        assert_eq!(c.cpu.r[0], 5);

        // $1A2F: 16-direction compass angle ((0,0)->1, (10,0)->0=E, (0,-10)->4=N).
        c.cpu.r[0] = 0;
        c.cpu.r[1] = 0;
        c.cpu.r[5] = 0x5030;
        c.cpu.set_pc(0x1A2F);
        assert!(c.bus.try_exec_trap(&mut c.cpu).is_some());
        assert_eq!(c.cpu.r[1], 1);
    }

    #[test]
    fn exec_14f1_dispatches_keypad_callback_and_mob_attrs_map_to_stic() {
        let mut words = vec![0u16; 4096];
        words[0x0000] = 0x90; // mob_pic_base = $5090
        words[0x0001] = 0x50;
        words[0x0004] = 0x30; // MAIN = $5030
        words[0x0005] = 0x50;
        words[0x000A] = 0x20;
        words[0x000B] = 0x50;
        words[0x000C] = 0x0080;
        words[0x0014] = 0x01F0; // MOB 0 -> GRAM card 62
        words[0x0020] = 82;
        words[0x0021] = u16::from(b'I');
        words[0x0022] = 0;
        words[0x0023] = 0x02FD;
        words[0x0024] = 0x0003;
        words[0x0025] = 0x00AF;

        // $5030 (MAIN): install $5060 into $035D, call JSR R5, $14F1 in a custom loop, then halt.
        // Loop writes $0201 = $BEEF after $14F1 returns so we prove $14F1 resumed the caller!
        let main_code: [u16; 12] = [
            0x02B8, 0x0060, // MVII #$5060 -> use SDBD for 16-bit
            0x0034, 0x0034, 0x0034, 0x0034, 0x0034, 0x0034, 0x0034, 0x0034, 0x0034, 0x00AF,
        ];
        words[0x0030..0x0030 + main_code.len()].copy_from_slice(&main_code);

        // $5060 ($035D controller dispatch table): [disc=0, keypad=$5070, action=0]
        words[0x0062] = 0x70;
        words[0x0063] = 0x50;
        // $5070 (keypad callback): store R0 into $0200, then JR R5 (returns via $1FF2 PULR R7!)
        words[0x0070] = 0x0240; // MVO R0, $0200
        words[0x0071] = 0x0200;
        words[0x0072] = 0x00AF; // JR R5

        // $5080 (MOB descriptor for OBJ0): 1 frame, pic_idx 0 at $5090.
        words[0x0084] = 1;
        words[0x0085] = 0;
        words[0x0090] = 0xAA;

        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
        let mut c = Console::load(&bytes, &Settings::standard()).unwrap();
        c.run_frame(Input::default());

        // Set $035D = $5060 and press keypad '1', then invoke $14F1 directly as a custom loop would.
        c.bus.system_ram[0x015D] = 0x5060;
        c.bus.input.left.keypad = 1 << 0; // keypad digit '1'
        c.cpu.flag_i = false;
        c.cpu.r[5] = 0x503A; // caller return PC
        c.cpu.set_pc(0x14F1);
        assert!(c.bus.try_exec_trap(&mut c.cpu).is_some());
        assert_eq!(c.cpu.pc(), 0x5070);
        // Step through callback (`MVO R0, $0200; JR R5`) and `$1FF2` (`PULR R7`).
        for _ in 0..4 {
            if c.cpu.pc() == 0x503A {
                break;
            }
            if c.bus.try_exec_trap(&mut c.cpu).is_none() {
                let _ = c.cpu.step(&mut c.bus);
            }
        }
        assert_eq!(c.cpu.pc(), 0x503A);
        assert_eq!(c.bus.system_ram[0], 1);

        // Verify EXEC MOB0 `[base+0] = $3AD7` maps to STIC X=$0770, Y=$05B0, A=$19F7 (card 62).
        c.bus.system_ram[0x011D] = 0x3AD7;
        c.bus.system_ram[0x011E] = 0x5080;
        c.bus.system_ram[0x011F] = 0x7000;
        c.bus.system_ram[0x0120] = 0x3000;
        c.bus.in_vblank1 = true;
        c.bus.in_vblank = true;
        c.cpu.r[1] = 2; // MOBs 0..4 via $1154
        c.cpu.r[5] = 0x503A;
        c.cpu.set_pc(0x1154);
        assert!(c.bus.try_exec_trap(&mut c.cpu).is_some());
        assert_eq!(c.bus.stic.regs[0], 0x0770);
        assert_eq!(c.bus.stic.regs[8], 0x05B0);
        assert_eq!(c.bus.stic.regs[16], 0x19F7);
        assert_eq!(c.bus.gram[62 * 8], 0xAA);
    }

    #[test]
    fn exec_music_staccato_tempo_rest_and_sfx_opcodes_match_boundary_contracts() {
        let mut words = vec![0u16; 4096];
        // Valid $5000 header pointing to simple idle loop.
        words[0x0004] = 0x30;
        words[0x0005] = 0x50;
        words[0x000A] = 0x20;
        words[0x000B] = 0x50;
        words[0x0020] = 82;
        words[0x0030] = 0x0200; // B $5030
        words[0x0031] = 0x0001;

        // $5100: Mode $02 music script: staccato note ($00FC -> 6 on + 2 off), extended prefix
        // ($03F2 + $00FC -> 70 on + 2 off), rest ($0004 -> 8 silent), end ($0000).
        words[0x0100] = 0x00FC;
        words[0x0101] = 0x03F2;
        words[0x0102] = 0x00FC;
        words[0x0103] = 0x0004;
        words[0x0104] = 0x0000;

        // $5120: SFX script exercising ch==3 all-channel volume (`0035`), 2-word `000F 03FF` noise
        // sweep delta (`$51 = $FF`), 2-word `00C3` alignment before `00CF` end.
        words[0x0120] = 0x03F5; // ch=3 vol=15 on all 3 channels
        words[0x0121] = 0x000F; // noise sweep delta
        words[0x0122] = 0x03FF; // -> $51 = $FF
        words[0x0123] = 0x002B; // wait 1 tick
        words[0x0124] = 0x0035; // ch=3 vol=0 silences all 3 channels
        words[0x0125] = 0x00C3; // 2-word op 0x3
        words[0x0126] = 0x03A0; // argument word (must NOT be parsed as Tone A)
        words[0x0127] = 0x00CF; // end SFX

        // $5140: Note word for $1AF4 (note 19 -> period $011D, dur 4 -> 8 ticks).
        words[0x0140] = (19 << 4) | 4;

        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
        let mut c = Console::load(&bytes, &Settings::standard()).unwrap();

        // Test Mode $02 unison + staccato gap + extended prefix + rest.
        c.bus.exec_start_music(0x5100, 0x02);
        c.bus.tick_exec_sound(&mut c.cpu); // startup delay 2 -> 1
        c.bus.tick_exec_sound(&mut c.cpu); // fetches $00FC: 3-channel unison, 6 on + mode 0x04
        assert_eq!(c.bus.scratch_ram[0x48], 6);
        assert_eq!(c.bus.scratch_ram[0x49], 0x04);
        assert_eq!(c.bus.psg.read(11), 0x0F);
        assert_eq!(c.bus.psg.read(12), 0x0F);
        assert_eq!(c.bus.psg.read(13), 0x0F);
        assert_eq!(c.bus.psg.read(0), c.bus.psg.read(1));
        for _ in 0..6 {
            c.bus.tick_exec_sound(&mut c.cpu); // 5 countdown ticks + 6th enters 2-frame silent gap
        }
        assert_eq!(c.bus.scratch_ram[0x49], 0x02);
        assert_eq!(c.bus.scratch_ram[0x48], 2);
        assert_eq!(c.bus.psg.read(11), 0);
        // Advance through 2-frame gap into extended-duration note ($03F2 + $00FC = 72 = 70 + 2).
        c.bus.tick_exec_sound(&mut c.cpu);
        c.bus.tick_exec_sound(&mut c.cpu);
        assert_eq!(c.bus.scratch_ram[0x48], 70);
        assert_eq!(c.bus.scratch_ram[0x49], 0x04);
        assert_eq!(c.bus.system_ram[0x015F], 0x5103);

        // Advance through 70 + 2 frames into rest ($0004): must stay silent for 8 frames.
        for _ in 0..72 {
            c.bus.tick_exec_sound(&mut c.cpu);
        }
        assert_eq!(c.bus.scratch_ram[0x48], 8);
        assert_eq!(c.bus.psg.read(11), 0);
        assert_eq!(c.bus.psg.read(12), 0);
        assert_eq!(c.bus.psg.read(13), 0);

        // Test SFX opcodes 0x5 (ch==3), 0x0F (noise sweep), 0x3 (2-word alignment) + 0x0CF.
        c.bus.exec_start_sfx(0x5120, 0x80, 0, true);
        c.bus.tick_exec_sound(&mut c.cpu); // startup delay
        c.bus.tick_exec_sound(&mut c.cpu); // executes 03F5, 000F 03FF, waits 1 on 002B
        assert_eq!(c.bus.psg.read(11), 0x0F);
        assert_eq!(c.bus.psg.read(12), 0x0F);
        assert_eq!(c.bus.psg.read(13), 0x0F);
        assert_eq!(c.bus.scratch_ram[0x51], 0xFF);
        c.bus.tick_exec_sound(&mut c.cpu); // executes 0035, 00C3 03A0, 00CF end
        assert_eq!(c.bus.psg.read(11), 0);
        assert_eq!(c.bus.psg.read(12), 0);
        assert_eq!(c.bus.psg.read(13), 0);
        assert_eq!(c.bus.scratch_ram[0x49], 0);

        // Test $1AF4 note decoder: period in R0, scaled duration in R1, tempo in R2.
        c.bus.system_ram[0x015F] = 0x5140;
        c.bus.scratch_ram[0x47] = 2;
        c.cpu.r[5] = 0x5030;
        c.cpu.set_pc(0x1AF4);
        assert!(c.bus.try_exec_trap(&mut c.cpu).is_some());
        assert_eq!(c.cpu.r[0], 0x011D);
        assert_eq!(c.cpu.r[1], 16); // dur 4 (8) * tempo 2
        assert_eq!(c.cpu.r[2], 2);
        assert_eq!(c.bus.system_ram[0x015F], 0x5141);
    }

    #[test]
    fn exec_proc_table_reloads_status_oneshot_and_counts_15bit_periods() {
        let mut words = vec![0u16; 4096];
        // $5002 process table at $501C, $5004 MAIN at $5040, $500A title at $5030.
        words[0x0002] = 0x1C;
        words[0x0003] = 0x50;
        words[0x0004] = 0x40;
        words[0x0005] = 0x50;
        words[0x000A] = 0x30;
        words[0x000B] = 0x50;
        words[0x0030] = 82;

        // Proc 0 ($501C): one-shot (period=3, word3=$80) -> $5050 increments $0160 and returns.
        words[0x001C] = 0x50;
        words[0x001D] = 0x50;
        words[0x001E] = 3;
        words[0x001F] = 0x80;

        // Proc 1 ($5020): 15-bit periodic (period_lo=2, word3=$01 -> 258 ticks) -> $5060.
        words[0x0020] = 0x60;
        words[0x0021] = 0x50;
        words[0x0022] = 2;
        words[0x0023] = 0x01;
        // Terminator.
        words[0x0024] = 0;
        words[0x0025] = 0;

        // $5040 MAIN: enable proc 0 via JSR R5, $1844 (R1=$501C), then return to EXEC loop.
        words[0x0040] = 0x0275; // PSHR R5
        words[0x0041] = 0x0001; // SDBD
        words[0x0042] = 0x02B9; // MVII #$501C, R1
        words[0x0043] = 0x001C;
        words[0x0044] = 0x0050;
        words[0x0045] = 0x0004; // JSR R5, $1844
        words[0x0046] = 0x0118;
        words[0x0047] = 0x0044;
        words[0x0048] = 0x02B7; // PULR R7

        // $5050 proc 0 callback: increment $0160 and return via JR R5.
        words[0x0050] = 0x0280; // MVI $0160, R0
        words[0x0051] = 0x0160;
        words[0x0052] = 0x0008; // INCR R0
        words[0x0053] = 0x0240; // MVO R0, $0160
        words[0x0054] = 0x0160;
        words[0x0055] = 0x00AF; // JR R5

        // $5060 proc 1 callback: increment $0161 and return via JR R5.
        words[0x0060] = 0x0280; // MVI $0161, R0
        words[0x0061] = 0x0161;
        words[0x0062] = 0x0008; // INCR R0
        words[0x0063] = 0x0240; // MVO R0, $0161
        words[0x0064] = 0x0161;
        words[0x0065] = 0x00AF; // JR R5

        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
        let mut c = Console::load(&bytes, &Settings::standard()).unwrap();

        // Dismiss title screen into RunningGame.
        let mut press = Input::default();
        press.left.action_top = true;
        for f in 0..18 {
            c.run_frame(if f == 12 { press } else { Input::default() });
        }
        // Run 40 frames (~13 ticks at 20 Hz): proc 0 (period 3, word3=$80) must fire ONCE
        // and auto-suspend by reloading $0125=3, $0126=$80. Proc 1 ($0102 = 258 ticks) must
        // borrow from high byte ($01 -> $00) without firing yet.
        for _ in 0..40 {
            c.run_frame(Input::default());
        }
        assert_eq!(c.bus.scratch_ram[0x60], 1, "word3=$80 one-shot proc must fire only once");
        assert_eq!(c.bus.scratch_ram[0x25], 3);
        assert_eq!(c.bus.scratch_ram[0x26], 0x80);
        assert_eq!(c.bus.scratch_ram[0x61], 0, "15-bit proc must not fire early on low-byte zero");
        assert_eq!(c.bus.scratch_ram[0x28], 0x00, "15-bit high byte must borrow 0x01 -> 0x00");
    }

    #[test]
    fn exec_object_timer_completion_and_collision_callbacks_dispatch() {
        let mut words = vec![0u16; 4096];
        // $5000 mob_pic_base = $5200, $5004 MAIN = $5040, $500A title = $5030.
        words[0x0000] = 0x00;
        words[0x0001] = 0x52;
        words[0x0004] = 0x40;
        words[0x0005] = 0x50;
        words[0x000A] = 0x30;
        words[0x000B] = 0x50;
        words[0x0030] = 82;

        // $5040 MAIN: return directly to EXEC main loop.
        words[0x0040] = 0x00AF; // JR R5

        // $5050 completion callback: store R0 into $0162, R1 low byte into $0163, return JR R5.
        words[0x0050] = 0x0240; // MVO R0, $0162
        words[0x0051] = 0x0162;
        words[0x0052] = 0x0241; // MVO R1, $0163
        words[0x0053] = 0x0163;
        words[0x0054] = 0x00AF; // JR R5

        // $5060 collision callback: store R0 into $0164, R3 (target mob) into $0165, return JR R5.
        words[0x0060] = 0x0240; // MVO R0, $0164
        words[0x0061] = 0x0164;
        words[0x0062] = 0x0243; // MVO R3, $0165
        words[0x0063] = 0x0165;
        words[0x0064] = 0x00AF; // JR R5

        // $5100 EXEC object descriptor: inner X/Y border callback $5070 at desc+0 (`0x0370` sets
        // bits 8 and 9 for `$0116..=$0119`), completion callback $5050 at desc+2, 1 frame, pic 0,
        // 1 collision rule (2 words) at desc+6 matching target MOB 1 (`(0 << 1) | 1`) -> $5060.
        words[0x0100] = 0x0370;
        words[0x0101] = 0x0050;
        words[0x0102] = 0x0050;
        words[0x0103] = 0x0050;
        words[0x0104] = 0x0001;
        words[0x0105] = 0x0000;
        words[0x0106] = 0x0002; // 2 words = 1 rule
        words[0x0107] = 0x0060; // low byte of $5060, high bits = 0
        words[0x0108] = 0x0150; // high byte of $5060, high bits = 1 -> target_bit = 1

        // $5070 border-limit callback: store R0 into $0167, R2 (edge 0..3) into $0168, return JR R5.
        words[0x0070] = 0x0240; // MVO R0, $0167
        words[0x0071] = 0x0167;
        words[0x0072] = 0x0242; // MVO R2, $0168
        words[0x0073] = 0x0168;
        words[0x0074] = 0x00AF; // JR R5

        // Solid 16-row sprite bitmap at $5200.
        for i in 0..16 {
            words[0x0200 + i] = 0x00FF;
        }

        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
        let mut c = Console::load(&bytes, &Settings::standard()).unwrap();

        let mut press = Input::default();
        press.left.action_top = true;
        for f in 0..18 {
            c.run_frame(if f == 12 { press } else { Input::default() });
        }

        // Configure OBJ 6 ($034D = system_ram[0x014D..]) with zero velocity, timer=2 ticks,
        // word5=$0200, and verify $141C marks word5 bit 15.
        let b = 0x011D + 6 * 8;
        c.bus.system_ram[b] = 0x1847; // VIS + INTR + YRES + white
        c.bus.system_ram[b + 1] = 0x5100;
        c.bus.system_ram[b + 2] = 0x3000;
        c.bus.system_ram[b + 3] = 0x3000;
        c.bus.system_ram[b + 4] = 0x0000;
        c.bus.system_ram[b + 5] = 0x0200;
        c.bus.system_ram[b + 6] = 0x0002;
        c.cpu.r[0] = 6;
        c.cpu.r[5] = 0x1FEC;
        c.cpu.set_pc(0x141C);
        assert!(c.bus.try_exec_trap(&mut c.cpu).is_some());
        assert_eq!(c.bus.system_ram[b + 5], 0x8200);

        // Simulate STIC collision latch on MOB 6 hitting MOB 1 (bit 1) AND border (bit 9).
        // STIC bit 9 alone must NOT trigger `desc+0` while velocity is zero.
        c.bus.stic.regs[0x18 + 6] = (1 << 1) | 0x0200;

        for _ in 0..10 {
            c.run_frame(Input::default());
        }
        // MOB collision ($5060) and timer completion ($5050) must fire; border callback ($5070)
        // must remain silent for a stationary object.
        assert_eq!(c.bus.scratch_ram[0x64], 6);
        assert_eq!(c.bus.scratch_ram[0x65], 1);
        assert_eq!(c.bus.scratch_ram[0x67], 0);
        assert_eq!(c.bus.scratch_ram[0x62], 6);
        assert_eq!(c.bus.scratch_ram[0x63], 0x4D); // low byte of $034D
        assert_eq!(c.bus.system_ram[0x011B], 0x034D); // $031B holds current EXEC object ptr
        assert_eq!(c.bus.system_ram[b + 6], 0); // [base+6] counts down to 0 and fires desc+2
        assert_eq!(c.bus.stic.regs[0x18 + 6], 0);

        // Move MOB 6 across the right X boundary ($0116 = $A0) -> software border callback fires
        // with R0 = 6 and R2 = 0 (right edge), leaving X unchanged.
        c.bus.system_ram[b + 2] = 0xA000;
        c.bus.system_ram[b + 4] = 0x2000; // vx = +32 (<< 3 -> +$0100 -> $A100 >= $A100)
        for _ in 0..4 {
            c.run_frame(Input::default());
        }
        assert_eq!(c.bus.scratch_ram[0x67], 6);
        assert_eq!(c.bus.scratch_ram[0x68], 0);
        assert_eq!(c.bus.system_ram[b + 2], 0xA000);
    }

    #[test]
    fn exec_collision_table_odd_bg_and_bit_swapped_targets() {
        let mut words = vec![0u16; 4096];
        words[0x0000] = 0x00;
        words[0x0001] = 0x52; // mob_pic_base = $5200
        words[0x0004] = 0x40;
        words[0x0005] = 0x50; // MAIN = $5040
        words[0x000A] = 0x30;
        words[0x000B] = 0x50;
        words[0x000C] = 0x0080;
        words[0x0030] = 83;
        words[0x0031] = 0x0000;
        words[0x0032] = 0x02B7; // PULR R7 -> skip directly to MAIN

        // $5040 MAIN: JR R5.
        words[0x0040] = 0x00AF;

        // $5050 background collision callback: store R0 -> $0160, R4 low byte -> $0161, JR R5.
        words[0x0050] = 0x0240;
        words[0x0051] = 0x0160;
        words[0x0052] = 0x0244;
        words[0x0053] = 0x0161;
        words[0x0054] = 0x00AF;

        // $5060 MOB-to-MOB collision callback: store R3 -> $0162, R2 low byte -> $0163, JR R5.
        words[0x0060] = 0x0243;
        words[0x0061] = 0x0162;
        words[0x0062] = 0x0242;
        words[0x0063] = 0x0163;
        words[0x0064] = 0x00AF;

        // $5100 descriptor with odd rule header `0x0005` (bit 0 = background handler at +7..8,
        // plus 2 MOB-to-MOB pairs at +9..12):
        // - Pair 0: `(w_lo>>8=2, w_hi>>8=1)` -> MOB 3 (`bit2=0, bit1=1, bit0=1`) -> $5060
        // - Pair 1: `(w_lo>>8=1, w_hi>>8=0)` -> MOB 4 (`bit2=1, bit1=0, bit0=0`) -> $5060
        words[0x0104] = 1;
        words[0x0106] = 0x0005;
        words[0x0107] = 0x0050;
        words[0x0108] = 0x0050; // bg_cb = $5050
        words[0x0109] = 0x0260;
        words[0x010A] = 0x0150; // target MOB 3 -> $5060
        words[0x010B] = 0x0160;
        words[0x010C] = 0x0050; // target MOB 4 -> $5060

        for i in 0..16 {
            words[0x0200 + i] = 0x00FF;
        }

        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
        let mut c = Console::load(&bytes, &Settings::standard()).unwrap();
        c.run_frame(Input::default());

        // Set up MOB 0 pointing at $5100 and inject STIC background (bit 8) + MOB 4 (bit 4).
        c.bus.system_ram[0x011D] = 0x1847;
        c.bus.system_ram[0x011E] = 0x5100;
        c.bus.system_ram[0x011F] = 0x4000;
        c.bus.system_ram[0x0120] = 0x4000;
        c.bus.stic.regs[0x18] = 0x0100 | (1 << 4);
        for _ in 0..4 {
            c.run_frame(Input::default());
        }
        assert_eq!(c.bus.scratch_ram[0x60], 0); // MOB 0 bg callback fired
        assert_eq!(c.bus.scratch_ram[0x61], 0x50); // R4 = $5050
        assert_eq!(c.bus.scratch_ram[0x62], 4); // R3 = target MOB 4
        assert_eq!(c.bus.scratch_ram[0x63], 0x00); // R2 = $5100 (desc)

        // Now inject MOB 3 (bit 3) and confirm pair `(2, 1)` decodes to MOB 3.
        c.bus.stic.regs[0x18] = 1 << 3;
        for _ in 0..4 {
            c.run_frame(Input::default());
        }
        assert_eq!(c.bus.scratch_ram[0x62], 3);
    }

    #[test]
    fn exec_word5_animation_accumulator_steps_and_wraps_frames() {
        let mut words = vec![0u16; 4096];
        words[0x0000] = 0x00;
        words[0x0001] = 0x52; // mob_pic_base = $5200
        words[0x0004] = 0x40;
        words[0x0005] = 0x50; // MAIN = $5040
        words[0x000A] = 0x30;
        words[0x000B] = 0x50;
        words[0x000C] = 0x0080;
        words[0x0030] = 83;
        words[0x0031] = 0x0000;
        words[0x0032] = 0x02B7; // PULR R7 -> skip directly to MAIN
        words[0x0040] = 0x00AF; // MAIN: JR R5

        // $5100 descriptor: 7 frames, pic_idx = 0.
        words[0x0104] = 7;
        words[0x0105] = 0;
        // $5110 descriptor: 2 frames, pic_idx = 0.
        words[0x0114] = 2;
        words[0x0115] = 0;

        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
        let mut c = Console::load(&bytes, &Settings::standard()).unwrap();
        c.run_frame(Input::default());

        // Set up OBJ0 with 7-frame rate 0x1F (0x01F0) and OBJ1 with 2-frame max rate 0x3F (0x03F0).
        c.bus.system_ram[0x011D] = 0x1847;
        c.bus.system_ram[0x011E] = 0x5100;
        c.bus.system_ram[0x011F] = 0x4000;
        c.bus.system_ram[0x0120] = 0x4000;
        c.bus.system_ram[0x0122] = 0x01F0;

        c.bus.system_ram[0x0125] = 0x1847;
        c.bus.system_ram[0x0126] = 0x5110;
        c.bus.system_ram[0x0127] = 0x5000;
        c.bus.system_ram[0x0128] = 0x4000;
        c.bus.system_ram[0x012A] = 0x03F0;

        // Align divider to step on the very next VBlank, then run 3 x 20 Hz ticks (9 frames).
        c.bus.scratch_ram[0x02] = 1;
        let mut obj0_seq = Vec::new();
        let mut obj1_seq = Vec::new();
        for f in 0..9 {
            c.run_frame(Input::default());
            if f % 3 == 0 {
                obj0_seq.push(c.bus.system_ram[0x0122]);
                obj1_seq.push(c.bus.system_ram[0x012A]);
            }
        }
        assert_eq!(obj0_seq, vec![0x7DF0, 0xF9F0, 0x75F1]);
        assert_eq!(obj1_seq, vec![0x03F1, 0x03F0, 0x03F1]);
    }

    #[test]
    fn exec_disc_release_dispatches_slot0_with_ffff() {
        let mut words = vec![0u16; 4096];
        words[0x0004] = 0x40;
        words[0x0005] = 0x50;
        words[0x000A] = 0x30;
        words[0x000B] = 0x50;
        words[0x0030] = 82;

        // $5020: $035D input table with disc callback $5050 at slot 0.
        words[0x0020] = 0x50;
        words[0x0021] = 0x50;

        // $5040 MAIN: set $035D = $5020, return via JR R5.
        words[0x0040] = 0x0001; // SDBD
        words[0x0041] = 0x02B8; // MVII #$5020, R0
        words[0x0042] = 0x0020;
        words[0x0043] = 0x0050;
        words[0x0044] = 0x0240; // MVO R0, $035D
        words[0x0045] = 0x035D;
        words[0x0046] = 0x00AF; // JR R5

        // $5050 disc callback: store R0 low byte in $0169, high byte in $016A, return JR R5.
        words[0x0050] = 0x0240; // MVO R0, $0169
        words[0x0051] = 0x0169;
        words[0x0052] = 0x0040; // SWAP R0
        words[0x0053] = 0x0240; // MVO R0, $016A
        words[0x0054] = 0x016A;
        words[0x0055] = 0x00AF; // JR R5

        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
        let mut c = Console::load(&bytes, &Settings::standard()).unwrap();

        let mut act = Input::default();
        act.left.action_top = true;
        for f in 0..18 {
            c.run_frame(if f == 12 { act } else { Input::default() });
        }
        // Press Disc::Sw (exec_dir = 10), then release to Neutral.
        let mut sw = Input::default();
        sw.left.disc = Disc::Sw;
        for _ in 0..4 {
            c.run_frame(sw);
        }
        assert_eq!(c.bus.scratch_ram[0x69], 10);
        assert_eq!(c.bus.scratch_ram[0x6A], 0);

        for _ in 0..4 {
            c.run_frame(Input::default());
        }
        assert_eq!(c.bus.scratch_ram[0x69], 0xFF);
        assert_eq!(c.bus.scratch_ram[0x6A], 0xFF);
    }

    #[test]
    fn exec_1a71_trampoline_supports_periodic_slot0_and_balanced_pulr_r7() {
        let mut words = vec![0u16; 4096];
        // $5002 process table at $501C: slot 0 = $1A71, word2 = 1, word3 = $00 (periodic!).
        words[0x0002] = 0x1C;
        words[0x0003] = 0x50;
        words[0x0004] = 0x40;
        words[0x0005] = 0x50;
        words[0x000A] = 0x30;
        words[0x000B] = 0x50;
        words[0x0030] = 82;

        words[0x001C] = 0x71;
        words[0x001D] = 0x1A;
        words[0x001E] = 1;
        words[0x001F] = 0x00;
        words[0x0020] = 0;
        words[0x0021] = 0;

        // $5040 MAIN: store $5050 into $0143/$0144 and return via JR R5.
        words[0x0040] = 0x0001; // SDBD
        words[0x0041] = 0x02B8; // MVII #$5050, R0
        words[0x0042] = 0x0050;
        words[0x0043] = 0x0050;
        words[0x0044] = 0x0240; // MVO R0, $0143
        words[0x0045] = 0x0143;
        words[0x0046] = 0x0040; // SWAP R0
        words[0x0047] = 0x0240; // MVO R0, $0144
        words[0x0048] = 0x0144;
        words[0x0049] = 0x00AF; // JR R5

        // $5050 indirect tick callback (NO PSHR R5 at entry, returns via PULR R7 like Q*bert).
        words[0x0050] = 0x0280; // MVI $0166, R0
        words[0x0051] = 0x0166;
        words[0x0052] = 0x0008; // INCR R0
        words[0x0053] = 0x0240; // MVO R0, $0166
        words[0x0054] = 0x0166;
        words[0x0055] = 0x02B7; // PULR R7

        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
        let mut c = Console::load(&bytes, &Settings::standard()).unwrap();

        let mut press = Input::default();
        press.left.action_top = true;
        for f in 0..18 {
            c.run_frame(if f == 12 { press } else { Input::default() });
        }
        for _ in 0..30 {
            c.run_frame(Input::default());
        }
        assert!(
            c.bus.scratch_ram[0x66] >= 8,
            "periodic $1A71 slot 0 must fire every 20 Hz tick (got {})",
            c.bus.scratch_ram[0x66]
        );
        assert_eq!(c.bus.scratch_ram[0x26], 0x00, "word3=$00 slot 0 must stay active");
        assert!(
            (0x02F1..=0x02F3).contains(&c.cpu.sp()),
            "stack must remain balanced across PULR R7 exits (SP=${:04X})",
            c.cpu.sp()
        );
    }

    #[test]
    fn exec_vblank_clears_stale_collision_latches_for_hidden_objects() {
        let mut words = vec![0u16; 4096];
        words[0x0000] = 0x00;
        words[0x0001] = 0x52; // mob_pic_base = $5200
        words[0x0004] = 0x40;
        words[0x0005] = 0x50;
        words[0x000A] = 0x30;
        words[0x000B] = 0x50;
        words[0x0030] = 82;

        words[0x0040] = 0x00AF; // MAIN: JR R5

        // $5070 border callback: increment $016B, return JR R5.
        words[0x0070] = 0x0280; // MVI $016B, R0
        words[0x0071] = 0x016B;
        words[0x0072] = 0x0008; // INCR R0
        words[0x0073] = 0x0240; // MVO R0, $016B
        words[0x0074] = 0x016B;
        words[0x0075] = 0x00AF; // JR R5

        // $5100 descriptor with border callback $5070 at desc+0.
        words[0x0100] = 0x0070;
        words[0x0101] = 0x0050;
        words[0x0104] = 0x0001;
        for i in 0..16 {
            words[0x0200 + i] = 0x00FF;
        }

        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
        let mut c = Console::load(&bytes, &Settings::standard()).unwrap();

        let mut act = Input::default();
        act.left.action_top = true;
        for f in 0..18 {
            c.run_frame(if f == 12 { act } else { Input::default() });
        }

        // Hidden OBJ 0 (attr/X non-zero, desc == 0) with a stale STIC border collision bit.
        let b = 0x011D;
        c.bus.system_ram[b] = 0x9852;
        c.bus.system_ram[b + 1] = 0x0000;
        c.bus.system_ram[b + 2] = 0x5400;
        c.bus.system_ram[b + 3] = 0x0A00;
        c.bus.stic.regs[0x18] = 0x0200;

        // Run 2 frames while hidden: VBlank must clear regs[0x18] without firing $5070.
        c.run_frame(Input::default());
        c.run_frame(Input::default());
        assert_eq!(c.bus.stic.regs[0x18], 0);
        assert_eq!(c.bus.scratch_ram[0x6B], 0);

        // Re-enable OBJ 0 safely inside the playfield: stale border callback must NOT fire.
        c.bus.system_ram[b + 1] = 0x5100;
        for _ in 0..4 {
            c.run_frame(Input::default());
        }
        assert_eq!(c.bus.scratch_ram[0x6B], 0);
    }

    #[test]
    fn exec_mob_gram_offsets_single_res_and_prio() {
        let mut words = vec![0u16; 4096];
        words[0x0000] = 0x00;
        words[0x0001] = 0x52; // mob_pic_base = $5200
        words[0x0004] = 0x40;
        words[0x0005] = 0x50;
        words[0x000A] = 0x30;
        words[0x000B] = 0x50;
        words[0x0030] = 82;
        // $5014..$501B custom MOB GRAM byte offsets (Frogger-style: MOB 7 at card 62, leaving
        // card 48/49 untouched; MOB 0 single-res at card 60; MOB 1 single-res at card 61).
        words[0x0014] = 0x01E0; // MOB 0 -> card 60
        words[0x0015] = 0x01E8; // MOB 1 -> card 61
        words[0x001B] = 0x01F0; // MOB 7 -> card 62

        words[0x0040] = 0x00AF; // MAIN: JR R5

        // Descriptor $5100 -> pic_idx 0 (1 frame).
        words[0x0104] = 0x0001;
        words[0x0105] = 0x0000;
        // Descriptor $5110 -> pic_idx 2 (1 frame).
        words[0x0114] = 0x0001;
        words[0x0115] = 0x0002;
        for i in 0..16 {
            words[0x0200 + i] = 0x00AA; // pic 0..1 (16 bytes)
        }
        for i in 0..8 {
            words[0x0210 + i] = 0x0055; // pic 2 (8 bytes)
        }

        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
        let mut c = Console::load(&bytes, &Settings::standard()).unwrap();

        let mut act = Input::default();
        act.left.action_top = true;
        for f in 0..18 {
            c.run_frame(if f == 12 { act } else { Input::default() });
        }

        // Seed card 48/49 (road car area) and card 61 (MOB 1 single-res slot).
        c.bus.gram[48 * 8..50 * 8].fill(0x3C);
        c.bus.gram[61 * 8..62 * 8].fill(0x77);

        // MOB 7: double-res ($0040) + PRIO bit 5 ($0020) -> card 62/63, PRIO ($2000) set.
        let b7 = 0x011D + 7 * 8;
        c.bus.system_ram[b7] = 0x1866;
        c.bus.system_ram[b7 + 1] = 0x5100;
        c.bus.system_ram[b7 + 2] = 0x3800;
        c.bus.system_ram[b7 + 3] = 0x1000;

        // MOB 0: single-res (bit 6 clear) + bit 14 ($4000) set -> card 60 only (must NOT overwrite
        // card 61), PRIO must be clear (bit 5 is 0).
        let b0 = 0x011D;
        c.bus.system_ram[b0] = 0x5802;
        c.bus.system_ram[b0 + 1] = 0x5110;
        c.bus.system_ram[b0 + 2] = 0x4000;
        c.bus.system_ram[b0 + 3] = 0x2000;

        c.run_frame(Input::default());

        // Cards 48/49 must remain completely untouched.
        assert!(c.bus.gram[48 * 8..50 * 8].iter().all(|&b| b == 0x3C));
        // MOB 7 copied 16 bytes into cards 62/63 and set PRIO ($2000) + card 62 ($01F0) + fg 6.
        assert!(c.bus.gram[62 * 8..64 * 8].iter().all(|&b| b == 0xAA));
        assert_eq!(c.bus.stic.regs[16 + 7], 0x29F6);
        // MOB 0 copied only 8 bytes into card 60 without clobbering card 61, and PRIO is clear.
        assert!(c.bus.gram[60 * 8..61 * 8].iter().all(|&b| b == 0x55));
        assert!(c.bus.gram[61 * 8..62 * 8].iter().all(|&b| b == 0x77));
        assert_eq!(c.bus.stic.regs[16], 0x09E2);
    }

    #[test]
    fn exec_secondary_header_1041_pulr_siblings_and_tolerance_routines() {
        use iv_cp1610::Bus as _;
        let mut words = vec![0u16; 4096];
        // Primary header at $5000.
        words[0x0004] = 0x40;
        words[0x0005] = 0x50;
        words[0x000A] = 0x30;
        words[0x000B] = 0x50;
        words[0x0030] = 82;
        words[0x0040] = 0x00AF; // JR R5

        // Secondary header at $5200 (MOB GRAM table at $5214 = $5200 + $14).
        words[0x0204] = 0x50;
        words[0x0205] = 0x52; // MAIN = $5250
        words[0x020A] = 0x30;
        words[0x020B] = 0x52; // title = $5230
        words[0x020C] = 0x0080; // post-title hook
        words[0x0213] = 0x0005; // border color 5
        words[0x0214] = 0x0190; // custom MOB 0 card 50
        words[0x0230] = 83;
        words[0x0231] = 0;
        // Post-title hook at $5232: ADDI #3, R5; JR R5 (skip title to $5250).
        words[0x0232] = 0x02FD;
        words[0x0233] = 0x0003;
        words[0x0234] = 0x00AF;
        words[0x0250] = 0x00AF;

        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
        let mut c = Console::load(&bytes, &Settings::standard()).unwrap();
        c.run_frame(Input::default());

        // $1041 with R0 = $5214 (hdr + $14) must parse $5200 and store $5214 in $02F0.
        c.cpu.r[0] = 0x5214;
        c.cpu.set_pc(0x1041);
        assert!(c.bus.try_exec_trap(&mut c.cpu).is_some());
        assert_eq!(c.bus.system_ram[0x00F0], 0x5214);
        assert_eq!(c.bus.exec_state.header.program_start, 0x5250);
        assert_eq!(c.bus.exec_state.header.mob_gram_card(0), 50);

        // $1739 / $1742 return via PULR R7 (not JR R5).
        c.bus.write(c.cpu.r[6], 0x5250);
        c.cpu.r[6] = c.cpu.r[6].wrapping_add(1);
        c.cpu.r[0] = 2;
        c.cpu.r[1] = 0x1234;
        c.cpu.r[4] = 0x0200;
        c.cpu.r[5] = 0xDEAD;
        c.cpu.set_pc(0x1742);
        assert!(c.bus.try_exec_trap(&mut c.cpu).is_some());
        assert_eq!(c.cpu.pc(), 0x5250);
        assert_eq!(c.bus.system_ram[0], 0x1234);
        assert_eq!(c.bus.system_ram[1], 0x1234);

        // $16FC pops target $2414 and return PC $5250, testing (ox=$38, oy=$18) within tol $2010.
        c.bus.write(c.cpu.r[6], 0x5250);
        c.cpu.r[6] = c.cpu.r[6].wrapping_add(1);
        c.bus.write(c.cpu.r[6], 0x2414);
        c.cpu.r[6] = c.cpu.r[6].wrapping_add(1);
        c.cpu.r[2] = 0x0038;
        c.cpu.r[3] = 0x0018;
        c.cpu.r[4] = 0x2010;
        c.cpu.set_pc(0x16FC);
        assert!(c.bus.try_exec_trap(&mut c.cpu).is_some());
        assert_eq!(c.cpu.pc(), 0x5250);
        assert!(c.cpu.flag_c);
        assert_eq!(c.cpu.r[4], 0x000C);
        assert_eq!(c.cpu.r[5], 0x000C);

        // $16E9 sets bit 14 of [R1], pops R1 then R0, and returns via JR R5.
        c.bus.system_ram[0x011D] = 0x1800;
        c.bus.write(c.cpu.r[6], 0x0007); // saved R0
        c.cpu.r[6] = c.cpu.r[6].wrapping_add(1);
        c.bus.write(c.cpu.r[6], 0x031D); // saved R1
        c.cpu.r[6] = c.cpu.r[6].wrapping_add(1);
        c.cpu.r[0] = 14;
        c.cpu.r[1] = 0x031D;
        c.cpu.r[5] = 0x5250;
        c.cpu.set_pc(0x16E9);
        assert!(c.bus.try_exec_trap(&mut c.cpu).is_some());
        assert_eq!(c.bus.system_ram[0x011D], 0x5800);
        assert_eq!(c.cpu.r[0], 0x0007);
        assert_eq!(c.cpu.r[1], 0x031D);
        assert_eq!(c.cpu.pc(), 0x5250);
    }

    #[test]
    fn exec_sfx_077_native_callback_and_3cf_keep_playing() {
        let mut words = vec![0u16; 4096];
        words[0x0004] = 0x40;
        words[0x0005] = 0x50;
        words[0x000A] = 0x30;
        words[0x000B] = 0x50;
        words[0x0030] = 82;
        words[0x0040] = 0x00AF;

        // SFX script at $5100: mixer $36 (369), native callback $5120 (077 020 051),
        // vol A = 13 (345), fire-and-forget end (3CF, must NOT silence PSG).
        words[0x0100] = 0x0369;
        words[0x0101] = 0x0077;
        words[0x0102] = 0x0020;
        words[0x0103] = 0x0051;
        words[0x0104] = 0x0345;
        words[0x0105] = 0x03CF;

        // Native CP1610 callback at $5120 (like Biplanes $5FF3): writes $50 to [R3] ($01F0)
        // and $03 to [R3+4] ($01F4), then returns via PULR R7.
        words[0x0120] = 0x02B8; // MVII #$50, R0
        words[0x0121] = 0x0050;
        words[0x0122] = 0x0258; // MVO@ R0, R3 ($01F0)
        words[0x0123] = 0x02FB; // ADDI #4, R3
        words[0x0124] = 0x0004;
        words[0x0125] = 0x02B8; // MVII #$03, R0
        words[0x0126] = 0x0003;
        words[0x0127] = 0x0258; // MVO@ R0, R3 ($01F4)
        words[0x0128] = 0x02B7; // PULR R7

        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
        let mut c = Console::load(&bytes, &Settings::standard()).unwrap();
        c.bus.exec_start_sfx(0x5100, 0x10, 0, true);
        c.bus.tick_exec_sound(&mut c.cpu); // initial delay 2 -> 1
        c.bus.tick_exec_sound(&mut c.cpu); // executes script through 3CF

        assert_eq!(c.bus.psg.read(0), 0x50);
        assert_eq!(c.bus.psg.read(4), 0x03);
        assert_eq!(c.bus.psg.read(8), 0x36);
        assert_eq!(c.bus.psg.read(11), 0x0D);
        assert_eq!(c.bus.scratch_ram[0x49], 0);
    }

    #[test]
    fn exec_header_500e_fg_bg_applies_on_exec_vblank_but_not_custom_isr_takeover() {
        // Case 1: Cartridge with `$500E = 1` that immediately installs its own VBlank ISR (like
        // Pitfall! and River Raid) must remain in Color Stack mode (`fg_bg_mode == false`).
        let mut custom_words = vec![0u16; 4096];
        custom_words[0x0004] = 0x40;
        custom_words[0x0005] = 0x50; // MAIN = $5040
        custom_words[0x000A] = 0x30;
        custom_words[0x000B] = 0x50;
        custom_words[0x000E] = 0x0001; // $500E = 1
        custom_words[0x0030] = 82;
        // $5040 MAIN: DIS; MVII #$60, R0; MVO R0, $0100; MVII #$50, R0; MVO R0, $0101; EIS; B $504A
        custom_words[0x0040] = 0x0003; // DIS
        custom_words[0x0041] = 0x02B8; // MVII #$60, R0
        custom_words[0x0042] = 0x0060;
        custom_words[0x0043] = 0x0240; // MVO R0, $0100
        custom_words[0x0044] = 0x0100;
        custom_words[0x0045] = 0x02B8; // MVII #$50, R0
        custom_words[0x0046] = 0x0050;
        custom_words[0x0047] = 0x0240; // MVO R0, $0101
        custom_words[0x0048] = 0x0101;
        custom_words[0x0049] = 0x0002; // EIS
        custom_words[0x004A] = 0x0220; // B -1 (self loop)
        custom_words[0x004B] = 0x0001;
        // $5060 custom ISR: MVO R0, $0020; JR R5
        custom_words[0x0060] = 0x0240;
        custom_words[0x0061] = 0x0020;
        custom_words[0x0062] = 0x00AF;

        let bytes: Vec<u8> = custom_words.iter().flat_map(|w| w.to_be_bytes()).collect();
        let mut c = Console::load(&bytes, &Settings::standard()).unwrap();
        let mut act = Input::default();
        act.left.action_top = true;
        for f in 0..20 {
            c.run_frame(if f == 12 { act } else { Input::default() });
        }
        assert!(
            !c.bus.stic.fg_bg_mode,
            "custom-ISR cartridge with $500E=1 must stay in Color Stack mode"
        );

        // Case 2: Cartridge with `$500E = 1` that keeps EXEC's default VBlank ISR (like Lock 'N'
        // Chase, Auto Racing, Checkers) must enter FG/BG mode on the first RunningGame VBlank.
        let mut exec_words = vec![0u16; 4096];
        exec_words[0x0004] = 0x40;
        exec_words[0x0005] = 0x50;
        exec_words[0x000A] = 0x30;
        exec_words[0x000B] = 0x50;
        exec_words[0x000E] = 0x0001;
        exec_words[0x0030] = 82;
        exec_words[0x0040] = 0x00AF; // MAIN: JR R5 (returns to EXEC main loop)

        let bytes2: Vec<u8> = exec_words.iter().flat_map(|w| w.to_be_bytes()).collect();
        let mut c2 = Console::load(&bytes2, &Settings::standard()).unwrap();
        for f in 0..20 {
            c2.run_frame(if f == 12 { act } else { Input::default() });
        }
        assert!(
            c2.bus.stic.fg_bg_mode,
            "EXEC-driven cartridge with $500E=1 must switch to FG/BG mode on first RunningGame VBlank"
        );
    }

    #[test]
    fn exec_1f35_resolves_bg_pic_base_live_from_02f0_header_pointer() {
        let mut words = vec![0u16; 4096];
        // Header 1 at $5000: bg_pic_base = $5200 (0xAA pattern).
        words[0x0004] = 0x80;
        words[0x0005] = 0x50;
        words[0x0006] = 0x00;
        words[0x0007] = 0x52;
        words[0x000A] = 0x70;
        words[0x000B] = 0x50;
        words[0x0070] = 82;

        // Header 2 at $5036 (Thunder Castle layout): bg_pic_base = $5300 (0x55 pattern).
        words[0x0036 + 6] = 0x00;
        words[0x0036 + 7] = 0x53;

        // $5080 MAIN: JR R5.
        words[0x0080] = 0x00AF;

        // $5100 GRAM table: 1 card from bg_pic_base index 0.
        words[0x0100] = 1;
        words[0x0101] = 0x0000;

        for i in 0..8 {
            words[0x0200 + i] = 0x00AA;
            words[0x0300 + i] = 0x0055;
        }

        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
        let mut c = Console::load(&bytes, &Settings::standard()).unwrap();
        // Switch $02F0 to Header 2's MOB table pointer ($5036 + $14 = $504A).
        c.bus.system_ram[0x00F0] = 0x504A;
        c.cpu.r[4] = 0x5080;
        c.cpu.r[5] = 0x5100;
        c.cpu.set_pc(0x1F35);
        assert!(c.bus.try_exec_trap(&mut c.cpu).is_some());

        assert_eq!(c.cpu.pc(), 0x5080);
        assert_eq!(&c.bus.gram[0..8], &[0x55; 8]);
    }

    #[test]
    fn exec_5008_procedural_gram_modes_and_flip_rot90_order() {
        let mut words = vec![0u16; 4096];
        words[0x0004] = 0x80;
        words[0x0005] = 0x50;
        words[0x0006] = 0x00;
        words[0x0007] = 0x52; // bg_pic_base = $5200
        words[0x000A] = 0x70;
        words[0x000B] = 0x50;
        words[0x0070] = 82;
        words[0x0080] = 0x00AF;

        // Asymmetric 'L' bitmap at bg_pic_base[0] ($5200..$5207) to test xflip-before-rot90.
        let l_card: [u8; 8] = [0x60, 0x60, 0x60, 0x60, 0x60, 0x60, 0x7E, 0x00];
        for (i, &b) in l_card.iter().enumerate() {
            words[0x0200 + i] = u16::from(b);
        }

        // GRAM descriptor table at $5100 (11 cards).
        let table: &[(u16, u16)] = &[
            (0x03FF, 0x03FC), // 0: mode 4 all-ones 4x4 double-pixel bitmap
            (0x002F, 0x00FD), // 1: mode 1 14-bit chain code
            (0x0051, 0x03B9), // 2: mode 1 leading vertical step
            (0x0231, 0x035F), // 3: mode 1 fill + rot90 CW
            (0x0331, 0x035F), // 4: mode 1 fill + rot90 CW + rot180
            (0x0081, 0x0001), // 5: mode 1 invert
            (0x0059, 0x014E), // 6: mode 6 10-bit curve
            (0x0259, 0x014E), // 7: mode 6 fill-up
            (0x0259, 0x014A), // 8: mode 2 fill-up + rot90 CCW
            (0x037B, 0x0146), // 9: mode 6 start_y=7 (w0[8]) + fill-up
            (0x0201, 0x0008), // 10: mode 0 bg_pic[0] with xflip + rot90 CW (xflip before rot90)
        ];
        words[0x0100] = table.len() as u16;
        for (i, &(w0, w1)) in table.iter().enumerate() {
            words[0x0101 + i * 2] = w0;
            words[0x0102 + i * 2] = w1;
        }

        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
        let mut c = Console::load(&bytes, &Settings::standard()).unwrap();
        c.cpu.r[4] = 0x5080;
        c.cpu.r[5] = 0x5100;
        c.cpu.set_pc(0x1F35);
        assert!(c.bus.try_exec_trap(&mut c.cpu).is_some());

        let expected: [[u8; 8]; 11] = [
            [0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF],
            [0x80, 0x40, 0x40, 0x20, 0x20, 0x10, 0x0C, 0x02],
            [0x00, 0x80, 0x40, 0x40, 0x20, 0x18, 0x04, 0x02],
            [0xFC, 0xF8, 0xE0, 0xC0, 0x00, 0x00, 0x00, 0x00],
            [0x00, 0x00, 0x00, 0x00, 0x03, 0x07, 0x1F, 0x3F],
            [0x7F, 0xBF, 0xDF, 0xEF, 0xF7, 0xFB, 0xFD, 0xFE],
            [0x40, 0x30, 0x0C, 0x03, 0x00, 0x00, 0x00, 0x00],
            [0x7F, 0x3F, 0x0F, 0x03, 0x00, 0x00, 0x00, 0x00],
            [0xF0, 0xF0, 0xE0, 0xE0, 0xC0, 0xC0, 0x80, 0x00],
            [0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x33],
            [0x00, 0x40, 0x40, 0x40, 0x40, 0x7F, 0x7F, 0x00],
        ];
        for (i, want) in expected.iter().enumerate() {
            assert_eq!(&c.bus.gram[i * 8..i * 8 + 8], want, "GRAM card {i} mismatch");
        }
    }

    #[test]
    fn exec_0102_divider_011a_linked_mobs_and_periodic_obj_callback() {
        let mut words = vec![0u16; 4096];
        words[0x0000] = 0x90;
        words[0x0001] = 0x50; // mob_pic_base = $5090
        words[0x0004] = 0x40;
        words[0x0005] = 0x50; // MAIN = $5040
        words[0x000A] = 0x30;
        words[0x000B] = 0x50;
        words[0x000C] = 0x0080; // PostTitleHook
        words[0x000E] = 0x0001; // FG/BG mode
        words[0x0014] = 0x01F0;
        words[0x0015] = 0x01E0;
        words[0x0030] = 82;
        // PostTitleHook immediately after NUL ($5032): draw non-zero BACKTAB cell and return to $1FE0.
        words[0x0032] = 0x02B8; // MVII #$0047, R0 ('A' white)
        words[0x0033] = 0x0047;
        words[0x0034] = 0x0240; // MVO R0, $0200
        words[0x0035] = 0x0200;
        words[0x0036] = 0x00AF; // JR R5 (to $1FE0 -> enter_title_screen with hook_drew_backtab)

        // $5040 MAIN: return to EXEC main loop.
        words[0x0040] = 0x00AF;

        // $5050 MOB0 periodic callback: increment scratch $0160 and re-arm [$031B + 6] = 1, JR R5
        // (matching Bump 'n' Jump's `$56F7` pattern).
        words[0x0050] = 0x0280; // MVI $0160, R0
        words[0x0051] = 0x0160;
        words[0x0052] = 0x0008; // INCR R0
        words[0x0053] = 0x0240; // MVO R0, $0160
        words[0x0054] = 0x0160;
        words[0x0055] = 0x02B8; // MVII #1, R0
        words[0x0056] = 0x0001;
        words[0x0057] = 0x0281; // MVI $031B, R1 (current EXEC object ptr)
        words[0x0058] = 0x031B;
        words[0x0059] = 0x02F9; // ADDI #6, R1
        words[0x005A] = 0x0006;
        words[0x005B] = 0x0248; // MVO@ R0, R1 (write 1 to [obj + 6])
        words[0x005C] = 0x00AF; // JR R5

        // $5070 MOB0 descriptor: completion/periodic callback = $5050.
        words[0x0072] = 0x50;
        words[0x0073] = 0x50;
        words[0x0074] = 1;

        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
        let mut c = Console::load(&bytes, &Settings::standard()).unwrap();
        c.run_frame(Input::default());
        // Post-title hook drew BACKTAB with $500E=1 -> TitleScreen must be in FG/BG mode.
        assert!(c.bus.stic.fg_bg_mode);

        // Exit title screen into RunningGame.
        let mut act = Input::default();
        act.left.action_top = true;
        for f in 0..14 {
            c.run_frame(if f == 10 { act } else { Input::default() });
        }
        assert!(c.bus.stic.fg_bg_mode);

        // Verify $0102 cycles 2 -> 1 -> 0 -> 2 across EXEC VBlanks.
        c.bus.scratch_ram[0x02] = 3;
        let mut divs = Vec::new();
        for _ in 0..4 {
            c.run_frame(Input::default());
            divs.push(c.bus.scratch_ram[0x02]);
        }
        assert_eq!(divs, vec![2, 1, 0, 2]);

        // Set up MOB0 with vel != 0, [base+6] = 1, and non-zero private state in [base+7]
        // (matching Bump 'n' Jump's enemy records), and link MOB1 to MOB0 via $011A bit 1 ($16CF).
        c.bus.system_ram[0x011D] = 0x1840; // MOB0 attr
        c.bus.system_ram[0x011E] = 0x5070; // desc
        c.bus.system_ram[0x011F] = 0x5000; // X = $50
        c.bus.system_ram[0x0120] = 0x4000; // Y = $40
        c.bus.system_ram[0x0121] = 0x0400; // non-zero horizontal velocity
        c.bus.system_ram[0x0123] = 0x0001; // [base+6] = 1
        c.bus.system_ram[0x0124] = 0x0233; // private game data in [base+7] (must NOT snap X/Y)

        c.bus.system_ram[0x0125] = 0x1042; // MOB1 attr (red body, own X/Y initially 0)
        c.bus.system_ram[0x0126] = 0x5070;
        c.bus.system_ram[0x0127] = 0x0000;
        c.bus.system_ram[0x0128] = 0x0000;
        c.bus.scratch_ram[0x1A] = 0x02; // link MOB1 to MOB0

        for _ in 0..9 {
            c.run_frame(Input::default());
        }
        // MOB0 callback fired repeatedly via $031B re-arm, preserved velocity, and did not snap
        // X/Y to [base+7].
        assert!(c.bus.scratch_ram[0x60] >= 2, "periodic MOB0 callback must fire repeatedly");
        assert_eq!(c.bus.system_ram[0x011B], 0x031D);
        assert_eq!(c.bus.system_ram[0x0121], 0x0400);
        assert_eq!(c.bus.system_ram[0x0123], 1);
        // MOB1 followed MOB0's moved (X, Y) position.
        assert_eq!(c.bus.system_ram[0x0127], c.bus.system_ram[0x011F]);
        assert_eq!(c.bus.system_ram[0x0128], c.bus.system_ram[0x0120]);
        assert!(c.bus.system_ram[0x011F] > 0x5000);
    }

    #[test]
    fn post_title_hook_pulr_r7_skips_title_and_1041_clears_old_mobs() {
        let mut words = vec![0u16; 4096];
        // Primary header at $5000 with $500C bit 7 hook doing `PULR R7` to skip title screen.
        words[0x0000] = 0x90;
        words[0x0001] = 0x50;
        words[0x0004] = 0x40;
        words[0x0005] = 0x50; // MAIN = $5040
        words[0x000A] = 0x30;
        words[0x000B] = 0x50;
        words[0x000C] = 0x0080;
        // $5032 post-title hook: draw a custom BACKTAB cell ($0200 = $0047), then PULR R7 ->
        // POST_TITLE_SKIP_RETURN -> enter_game_main_direct (preserving the hook's BACKTAB art).
        words[0x0030] = 83;
        words[0x0031] = 0x0000; // NUL
        words[0x0032] = 0x02B8; // MVII #$0047, R0
        words[0x0033] = 0x0047;
        words[0x0034] = 0x0240; // MVO R0, $0200
        words[0x0035] = 0x0200;
        words[0x0036] = 0x02B7; // PULR R7 -> POST_TITLE_SKIP_RETURN -> enter_game_main_direct

        // $5040 MAIN: mark $0160 = 1 and return to EXEC main loop.
        words[0x0040] = 0x02B8; // MVII #1, R0
        words[0x0041] = 0x0001;
        words[0x0042] = 0x0240; // MVO R0, $0160
        words[0x0043] = 0x0160;
        words[0x0044] = 0x00AF; // JR R5

        // Secondary header at $5100 (for $1041 with R0 = $5114), also skipping title via PULR R7.
        words[0x0100] = 0x90;
        words[0x0101] = 0x50;
        words[0x0104] = 0x40;
        words[0x0105] = 0x51; // MAIN2 = $5140
        words[0x010A] = 0x30;
        words[0x010B] = 0x51;
        words[0x010C] = 0x0080;
        words[0x0130] = 83;
        words[0x0131] = 0x0000;
        words[0x0132] = 0x02B7; // PULR R7
        words[0x0140] = 0x02B8; // MVII #2, R0
        words[0x0141] = 0x0002;
        words[0x0142] = 0x0240; // MVO R0, $0160
        words[0x0143] = 0x0160;
        words[0x0144] = 0x00AF; // JR R5

        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
        let mut c = Console::load(&bytes, &Settings::standard()).unwrap();
        // Without any button press, PULR R7 skips TitleScreen directly into RunningGame MAIN
        // while preserving BACKTAB art drawn by the hook (Frogger, Carnival, DK Jr, etc.).
        c.run_frame(Input::default());
        assert_eq!(c.bus.exec_state.phase, exec::ExecPhase::RunningGame);
        assert_eq!(c.bus.scratch_ram[0x60], 1);
        assert_eq!(c.bus.system_ram[0], 0x0047);

        // Populate a live EXEC object and STIC MOB, then boot secondary header via $1041.
        c.bus.system_ram[0x011D] = 0x1840;
        c.bus.system_ram[0x011E] = 0x5070;
        c.bus.system_ram[0x011F] = 0x5000;
        c.bus.system_ram[0x0120] = 0x4000;
        c.bus.scratch_ram[0x1A] = 0x06;
        c.bus.stic.write(0, 0x0250, true);

        c.cpu.r[0] = 0x5114;
        c.cpu.set_pc(0x1041);
        assert!(c.bus.try_exec_trap(&mut c.cpu).is_some());
        c.run_frame(Input::default());

        assert_eq!(c.bus.exec_state.phase, exec::ExecPhase::RunningGame);
        assert_eq!(c.bus.scratch_ram[0x60], 2);
        assert_eq!(c.bus.system_ram[0], 0); // $1041 cleared prior BACKTAB before secondary header
        assert_eq!(c.bus.system_ram[0x011E], 0); // old MOB0 descriptor cleared
        assert_eq!(c.bus.scratch_ram[0x1A], 0); // linked MOB mask cleared
        assert_eq!(c.bus.stic.regs[0], 0); // leftover STIC MOB0 hidden
    }

    #[test]
    fn exec_velocity_scale_0115_and_software_border_bounds_match_hardware() {
        let mut words = vec![0u16; 4096];
        words[0x0000] = 0x00;
        words[0x0001] = 0x52; // mob_pic_base = $5200
        words[0x0004] = 0x40;
        words[0x0005] = 0x50; // MAIN = $5040
        words[0x000A] = 0x30;
        words[0x000B] = 0x50;
        words[0x000C] = 0x0080; // post-title hook skips straight to MAIN
        words[0x0030] = 81;
        words[0x0031] = 0x0000;
        words[0x0032] = 0x02B7; // PULR R7
        words[0x0040] = 0x00AF; // MAIN: JR R5

        // $5060 border callback: record R0 -> $0170, R2 (edge) -> $0171, R3 -> $0318, then return.
        words[0x0060] = 0x0240; // MVO R0, $0170
        words[0x0061] = 0x0170;
        words[0x0062] = 0x0242; // MVO R2, $0171
        words[0x0063] = 0x0171;
        words[0x0064] = 0x0243; // MVO R3, $0318 (16-bit system RAM)
        words[0x0065] = 0x0318;
        words[0x0066] = 0x00AF; // JR R5

        // $5100 descriptor: inner X & Y (`0x0360` -> bits 8 & 9 set), border_cb = $5060.
        words[0x0100] = 0x0360;
        words[0x0101] = 0x0050;
        words[0x0104] = 0x0001;

        // $5110 descriptor: outer X (`bit 8 = 0`), inner Y (`bit 9 = 1`), border_cb = $5060.
        words[0x0110] = 0x0260;
        words[0x0111] = 0x0050;
        words[0x0114] = 0x0001;

        // $5120 descriptor: inner X & Y (`0x0300`), border_cb = $0000 (clamped player object).
        words[0x0120] = 0x0300;
        words[0x0121] = 0x0000;
        words[0x0124] = 0x0001;

        for i in 0..16 {
            words[0x0200 + i] = 0x00FF;
        }

        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
        let mut c = Console::load(&bytes, &Settings::standard()).unwrap();
        c.run_frame(Input::default());

        // Verify EXEC boot defaults in $0115..=$0119.
        assert_eq!(&c.bus.scratch_ram[0x15..=0x19], &[0x0C, 0xA0, 0x08, 0x60, 0x08]);

        // Astrosmash case: $0115 = $0E (<< 5), $0118 = $58, $0119 = $00.
        // An enemy spawned at Y = $0000 with vy = +6 moves to $00C0 on one 20 Hz tick without
        // triggering border_cb even if STIC border bit 9 is set.
        c.bus.scratch_ram[0x15] = 0x0E;
        c.bus.scratch_ram[0x18] = 0x58;
        c.bus.scratch_ram[0x19] = 0x00;
        let obj3 = 0x011D + 3 * 8;
        c.bus.system_ram[obj3] = 0x588F;
        c.bus.system_ram[obj3 + 1] = 0x5100;
        c.bus.system_ram[obj3 + 2] = 0x2D00;
        c.bus.system_ram[obj3 + 3] = 0x0000;
        c.bus.system_ram[obj3 + 4] = 0x0006; // vy = +6 -> +$00C0 per tick under $0E (<< 5)
        c.bus.stic.regs[0x18 + 3] = 0x0200;
        c.bus.scratch_ram[0x02] = 1; // next VBlank hits sub_tick == 0
        c.run_frame(Input::default());
        assert_eq!(c.bus.system_ram[obj3 + 3], 0x00C0);
        assert_eq!(c.bus.scratch_ram[0x70], 0); // border_cb must NOT fire on spawn

        // Crossing bottom Y ($0118 = $58) fires border_cb with R2 = 2 and R3 = $5900, leaving Y.
        c.bus.system_ram[obj3 + 3] = 0x5840;
        c.bus.scratch_ram[0x02] = 1;
        c.run_frame(Input::default());
        assert_eq!(c.bus.system_ram[obj3 + 3], 0x5840);
        assert_eq!(c.bus.scratch_ram[0x70], 3);
        assert_eq!(c.bus.scratch_ram[0x71], 2);
        assert_eq!(c.bus.system_ram[0x0118], 0x5900);

        // Moving upward past Y_MIN = $00 (vy = -64 -> -$0800) fires R2 = 3, R3 = $FE00.
        c.bus.system_ram[obj3 + 3] = 0x0600;
        c.bus.system_ram[obj3 + 4] = 0x00C0;
        c.bus.scratch_ram[0x02] = 1;
        c.run_frame(Input::default());
        assert_eq!(c.bus.system_ram[obj3 + 3], 0x0600);
        assert_eq!(c.bus.scratch_ram[0x71], 3);
        assert_eq!(c.bus.system_ram[0x0118], 0xFE00);

        // Outer X mode (desc+0 bit 8 = 0, $0117 = $10, $0115 = $0C -> << 3): moving left past
        // $1000 succeeds down to $0080, then triggers R2 = 1 with R3 = $FFC0 at < $0000.
        c.bus.scratch_ram[0x15] = 0x0C;
        c.bus.scratch_ram[0x17] = 0x10;
        c.bus.system_ram[obj3 + 1] = 0x5110;
        c.bus.system_ram[obj3 + 2] = 0x0B00;
        c.bus.system_ram[obj3 + 3] = 0x2600;
        c.bus.system_ram[obj3 + 4] = 0xE800; // vx = -24 -> -$00C0
        c.bus.scratch_ram[0x70] = 0;
        c.bus.scratch_ram[0x02] = 1;
        c.run_frame(Input::default());
        assert_eq!(c.bus.system_ram[obj3 + 2], 0x0A40);
        assert_eq!(c.bus.scratch_ram[0x70], 0);
        c.bus.system_ram[obj3 + 2] = 0x0080;
        c.bus.scratch_ram[0x02] = 1;
        c.run_frame(Input::default());
        assert_eq!(c.bus.system_ram[obj3 + 2], 0x0080);
        assert_eq!(c.bus.scratch_ram[0x70], 3);
        assert_eq!(c.bus.scratch_ram[0x71], 1);
        assert_eq!(c.bus.system_ram[0x0118], 0xFFC0);

        // Bit 15 (`0x8000`) holds motion while still decrementing [base+6].
        c.bus.system_ram[obj3] = 0x9A46;
        c.bus.system_ram[obj3 + 2] = 0x2000;
        c.bus.system_ram[obj3 + 4] = 0x0600;
        c.bus.system_ram[obj3 + 6] = 0x0005;
        c.bus.scratch_ram[0x02] = 1;
        c.run_frame(Input::default());
        assert_eq!(c.bus.system_ram[obj3 + 2], 0x2000);
        assert_eq!(c.bus.system_ram[obj3 + 6], 0x0004);

        // border_cb == 0 clamps inner bounds ($0117 = $10) without firing a callback.
        c.bus.system_ram[obj3] = 0x1A66;
        c.bus.system_ram[obj3 + 1] = 0x5120;
        c.bus.system_ram[obj3 + 2] = 0x11A0;
        c.bus.system_ram[obj3 + 4] = 0xC600; // vx = -58 -> -$01D0 -> $0FD0 < $1000
        c.bus.scratch_ram[0x02] = 1;
        c.run_frame(Input::default());
        assert_eq!(c.bus.system_ram[obj3 + 2], 0x11A0);

        // Verify $0115 = $02 (<< 4), $0115 = $10 (<< 7), and $0115 = $09 (<< 1).
        c.bus.system_ram[obj3 + 2] = 0x4000;
        c.bus.system_ram[obj3 + 4] = 0x0600; // vx = +6
        c.bus.scratch_ram[0x15] = 0x02;
        c.bus.scratch_ram[0x02] = 1;
        c.run_frame(Input::default());
        assert_eq!(c.bus.system_ram[obj3 + 2], 0x4060); // +6 << 4

        c.bus.scratch_ram[0x15] = 0x10;
        c.bus.scratch_ram[0x02] = 1;
        c.run_frame(Input::default());
        assert_eq!(c.bus.system_ram[obj3 + 2], 0x4360); // +6 << 7 (+$0300)

        c.bus.scratch_ram[0x15] = 0x09;
        c.bus.scratch_ram[0x02] = 1;
        c.run_frame(Input::default());
        assert_eq!(c.bus.system_ram[obj3 + 2], 0x436C); // +6 << 1 (+$000C)
    }
}
