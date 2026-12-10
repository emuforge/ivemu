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
pub const STATE_VERSION: u32 = 1;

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
        let vblank_cycles = self.bus.stic.region.vblank_cycles();

        // Phase 1: VBlank window (SR1/INTRM asserted, STIC & GRAM/GROM accessible).
        self.bus.in_vblank = true;
        self.bus.stic.start_vblank();
        let mut elapsed: u32 = 0;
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
        let vblank_cycles = self.bus.stic.region.vblank_cycles();

        self.bus.in_vblank = true;
        self.bus.stic.start_vblank();
        let mut elapsed: u32 = 0;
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
}
