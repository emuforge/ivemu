//! Built-in open-source Intellivision EXEC replacement (`$1000`–`$1FFF`).
//!
//! Written from scratch from public Intellivision cartridge header and EXEC interface
//! documentation (zero Mattel EXEC bytes, zero disassemblies).
//!
//! Architecture:
//! - Contains genuine native CP1610 code at `$1004`–`$101D` for the standard hardware interrupt
//!   wrapper (`$1004` saves `R0`–`R5` + flags, sets `R5 = $1014`, jumps through `$0100`–`$0101`;
//!   `$1014` restores flags + `R5`–`R0`, executes `EIS`, and pops `R7`).
//! - Uses well-defined trap PCs inside `$1000`–`$1FFF` (`BOOT_TRAP`, `DEFAULT_ISR_TRAP`,
//!   `TITLE_WAIT_TRAP`, `MAIN_LOOP_TRAP`, and documented EXEC subroutine entry points) handled
//!   cleanly in Rust when running our built-in EXEC.
//! - When `ivemu-dev --features firmware` loads an external developer dump, all traps are
//!   disabled and the CPU executes the external ROM natively word for word.
#![forbid(unsafe_code)]

use forge_state::{StateIo, Stateful};
use iv_cp1610::Cp1610;

/// Boot entry address (`$1000`).
pub const BOOT_TRAP: u16 = 0x1000;
/// Native CP1610 interrupt entry (`$1004`..=`$1013`).
pub const ISR_ENTRY: u16 = 0x1004;
/// Native CP1610 interrupt return epilogue (`$1014`..=`$101D`).
pub const ISR_RETURN: u16 = 0x1014;
/// Default EXEC VBlank ISR handler installed into `$0100`–`$0101` at boot.
pub const DEFAULT_ISR_TRAP: u16 = 0x1026;
/// Return point after a `$500C` bit-7 post-title-string hook returns via `JR R5`.
/// Hooks that skip the EXEC title screen (e.g. `ADDI #3, R5; JR R5` or `PULR R7`) land in
/// `$1FE1..=$1FE6`.
pub const POST_TITLE_HOOK_RETURN: u16 = 0x1FE0;
/// Stack return address pushed before calling a `$500C` bit-7 post-title hook so hooks that pop
/// the EXEC title-screen frame (`PULR R7` or `PULR R5; ...; PULR R7`, e.g. Bump 'n' Jump) skip
/// the title wait loop and launch `$5004` (`MAIN`) immediately.
pub const POST_TITLE_SKIP_RETURN: u16 = 0x1FE1;
/// Idle loop while waiting on our built-in title screen.
pub const TITLE_IDLE_LOOP: u16 = 0x1FE8;
/// EXEC main scheduler loop entered after calling the game's `$5004` init routine.
pub const EXEC_MAIN_LOOP: u16 = 0x1FEC;
/// Return trampoline after an EXEC-invoked game callback (`JR R5`).
pub const CALLBACK_RETURN: u16 = 0x1FF0;
/// Return trampoline after a synchronous callback dispatched by `$17D5` / `$11FA` from a custom
/// game main loop: drains remaining queued callbacks, then returns to the caller via `PULR R7`.
pub const PROC_DRAIN_RETURN: u16 = 0x1FF1;
/// Native CP1610 single-word `PULR R7` return trampoline used by `$14F1` / `$152F` when
/// dispatching a `$035D` hand-controller callback directly from a caller's context.
pub const POP_R7_RETURN: u16 = 0x1FF2;
/// Sentinel return address pushed on the stack when executing a native CP1610 callback invoked
/// by SFX bytecode opcode `0x077` (e.g. Biplanes `$5FF3`, BurgerTime `$6F02`).
pub const SFX_CB_RETURN: u16 = 0x1FF3;
/// Native CP1610 epilogue for `$17C1` (`PULR R4; PULR R3; PULR R2; PULR R1; PULR R7`).
pub const RESTORE_R1_R4: u16 = 0x1FF4;
/// Native CP1610 epilogue for `$17C0` (`PULR R4; PULR R3; PULR R2; PULR R1; PULR R0; PULR R7`).
pub const RESTORE_R0_R4: u16 = 0x1FFA;

/// Builds the 4096-word native CP1610 ROM image for our built-in EXEC (`$1000`–`$1FFF`).
#[must_use]
pub fn build_exec_rom() -> Box<[u16; 4096]> {
    // Fill unused words with `MOVR R5, R7` (0x00AF = `JR R5`) so an unexpected call into an
    // unimplemented EXEC address safely returns if not trapped.
    let mut rom = Box::new([0x00AFu16; 4096]);

    // $1000..$1003: Reset stub (trapped by BOOT_TRAP when built-in EXEC is active).
    rom[0x0000] = 0x0034; // NOP
    rom[0x0001] = 0x0034;
    rom[0x0002] = 0x0034;
    rom[0x0003] = 0x0034;

    // $1004..$1013: Exact 16-word hardware VBlank ISR wrapper (saves R0..R5 + status flags, sets
    // R5 = $1014, jumps indirectly via bidecle at $0100/$0101).
    let isr_entry: [u16; 16] = [
        0x0270, // $1004: PSHR R0 (MVO@ R0, R6)
        0x0030, // $1005: GSWD R0
        0x0270, // $1006: PSHR R0
        0x0271, // $1007: PSHR R1
        0x0272, // $1008: PSHR R2
        0x0273, // $1009: PSHR R3
        0x0274, // $100A: PSHR R4
        0x0275, // $100B: PSHR R5
        0x0001, // $100C: SDBD
        0x02BD, // $100D: MVII #$1014, R5
        0x0014, // $100E:   lo = $14
        0x0010, // $100F:   hi = $10
        0x02BC, // $1010: MVII #$0100, R4
        0x0100, // $1011:   $0100
        0x0001, // $1012: SDBD
        0x02A7, // $1013: MVI@ R4, R7 (PC = mem[$0100] | (mem[$0101] << 8))
    ];
    rom[0x0004..0x0014].copy_from_slice(&isr_entry);

    // $1014..$101D: Standard ISR return epilogue (restores R5..R0 + flags, EIS, PULR R7).
    let isr_return: [u16; 10] = [
        0x02B5, // $1014: PULR R5
        0x02B4, // $1015: PULR R4
        0x02B3, // $1016: PULR R3
        0x02B2, // $1017: PULR R2
        0x02B1, // $1018: PULR R1
        0x02B0, // $1019: PULR R0
        0x0038, // $101A: RSWD R0
        0x02B0, // $101B: PULR R0
        0x0002, // $101C: EIS
        0x02B7, // $101D: PULR R7
    ];
    rom[0x0014..0x001E].copy_from_slice(&isr_return);

    // $1026: Default EXEC ISR stub (trapped in Rust, returns via JR R5 -> $1014).
    rom[0x0026] = 0x00AF; // JR R5

    // $1FE0: Return target for $500C bit-7 post-title hook (trapped in Rust).
    rom[0x0FE0] = 0x0034; // NOP

    // $1FE8..$1FEA: Title screen idle loop (`EIS; B $1FE8`).
    rom[0x0FE8] = 0x0002; // EIS
    rom[0x0FE9] = 0x0220; // B backward
    rom[0x0FEA] = 0x0002; // PC($1FEB) - 2 - 1 = $1FE8

    // $1FEC..$1FEE: EXEC game-engine main loop (`EIS; B $1FEC`).
    rom[0x0FEC] = 0x0002; // EIS
    rom[0x0FED] = 0x0220; // B backward
    rom[0x0FEE] = 0x0002; // -> $1FEC

    // $1FF0: Return point for EXEC-invoked callbacks.
    rom[0x0FF0] = 0x0034;
    // $1FF2: Native `PULR R7` trampoline for synchronous `$14F1` / `$152F` callback calls.
    rom[0x0FF2] = 0x02B7; // PULR R7

    // $1FF4..$1FF8: Native CP1610 restore epilogue pushed by `$17C1`.
    rom[0x0FF4] = 0x02B4; // PULR R4
    rom[0x0FF5] = 0x02B3; // PULR R3
    rom[0x0FF6] = 0x02B2; // PULR R2
    rom[0x0FF7] = 0x02B1; // PULR R1
    rom[0x0FF8] = 0x02B7; // PULR R7

    // $1FFA..$1FFF: Native CP1610 restore epilogue pushed by `$17C0`.
    rom[0x0FFA] = 0x02B4; // PULR R4
    rom[0x0FFB] = 0x02B3; // PULR R3
    rom[0x0FFC] = 0x02B2; // PULR R2
    rom[0x0FFD] = 0x02B1; // PULR R1
    rom[0x0FFE] = 0x02B0; // PULR R0
    rom[0x0FFF] = 0x02B7; // PULR R7

    rom
}

/// Phase of our built-in EXEC boot and game-engine lifecycle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExecPhase {
    /// Freshly powered on; waiting for `$1000` boot sequence.
    #[default]
    Boot,
    /// Running a cartridge's `$500C` bit-7 post-title-string hook (which may never return).
    PostTitleHook,
    /// Displaying our clean title screen and waiting for any player input (or timeout).
    TitleScreen,
    /// Running the cartridge's `$5004` program start / game loop.
    RunningGame,
}

/// Parsed `$5000` cartridge header fields.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CartHeader {
    /// `$5000`–`$5001`: MOB picture base.
    pub mob_pic_base: u16,
    /// `$5002`–`$5003`: Process / event table pointer.
    pub process_table: u16,
    /// `$5004`–`$5005`: Program start address (`MAIN`).
    pub program_start: u16,
    /// `$5006`–`$5007`: Background graphics base.
    pub bg_pic_base: u16,
    /// `$5008`–`$5009`: GRAM graphics base.
    pub gram_pic_base: u16,
    /// `$500A`–`$500B`: Copyright year + title string pointer.
    pub title_ptr: u16,
    /// `$500C`: Cartridge flags (`bit 7` = run code after title NUL, `bit 6` = Intv II compat).
    pub flags: u16,
    /// `$500D`: Border extension control (`$0032`: bit 0 = left, bit 1 = top).
    pub border_ctrl: u16,
    /// `$500E`: Display mode (`0` = Color Stack, `1` = FG/BG or Color Stack select).
    pub display_mode: u16,
    /// `$500F`–`$5012`: Initial Color Stack values 0..3.
    pub color_stack: [u8; 4],
    /// `$5013`: Initial border color (`0..=15`, written to STIC `$002C`).
    pub border_color: u8,
    /// `$5014`–`$501B`: MOB `0..7` GRAM byte offsets (`card * 8`, `0x000..=0x1F8`).
    pub mob_gram_offsets: [u16; 8],
}

impl CartHeader {
    /// Returns the GRAM card index (`0..=63`) assigned to MOB `m` by cartridge header
    /// `$5014..=$501B`, falling back to the standard descending double-res layout `62 - m * 2`
    /// when all 8 header slots are zero (e.g., minimal synthetic test headers).
    pub fn mob_gram_card(&self, m: usize) -> usize {
        if self.mob_gram_offsets.iter().any(|&w| w != 0) {
            usize::from((self.mob_gram_offsets[m] >> 3) & 0x3F)
        } else {
            62 - m * 2
        }
    }
}

/// Runtime state of our open-source EXEC replacement.
#[derive(Clone, Debug, Default)]
pub struct ExecState {
    /// Current lifecycle phase.
    pub phase: ExecPhase,
    /// Parsed `$5000` cartridge header.
    pub header: CartHeader,
    /// Frame counter since reset (incremented in default EXEC ISR).
    pub frame_count: u32,
    /// Title screen countdown before auto-advancing if player presses a key.
    pub title_frames: u32,
    /// Previous left controller input byte (for edge detection on title screen and keypad).
    pub prev_left: u8,
    /// Previous right controller input byte (for edge detection on title screen and keypad).
    pub prev_right: u8,
    /// Pseudo-random state for EXEC RNG routines (`$1738` / `$1867`).
    pub rng_state: u16,
    /// EXEC 20 Hz sub-frame divider (`0..=2`).
    pub sub_tick: u8,
    /// Active STIC display enable shadow.
    pub active_display: bool,
    /// Pending game callback address to invoke on the next cycle.
    pub pending_callback: Option<u16>,
    /// Set during VBlank when a key press ends our built-in title screen; consumed in main context
    /// at `TITLE_IDLE_LOOP` so custom ISRs never interfere with title exit.
    pub title_exit_ready: bool,
    /// Pending `$035D` hand-controller callback `(cb_addr, arg_r0, player)` queued by VBlank or
    /// `$14F1` and dispatched in main context at `EXEC_MAIN_LOOP`.
    pub pending_input: Option<(u16, u16, u16)>,
    /// Scheduled EXEC timer/process callbacks: `(target_addr, remaining_ticks)`.
    pub timers: [(u16, u16); 8],
    /// Periodic `$5002` cartridge process table entries: `(addr, reload_lo, reload_hi_status)`.
    pub procs: [(u16, u16, u16); 8],
    /// Pending process callbacks queued for execution in the current 20 Hz tick.
    pub pending_procs: [u16; 8],
    /// Number of valid entries in `pending_procs`.
    pub pending_proc_len: u8,
    /// Pending EXEC object completion/collision callbacks `(addr, r0, r1, r2, r3)`.
    pub pending_obj_cbs: [(u16, u16, u16, u16, u16); 16],
    /// Number of valid entries in `pending_obj_cbs`.
    pub pending_obj_cb_len: u8,
    /// Unhandled EXEC entry points observed during execution (diagnostic only, not saved).
    pub unhandled_calls: Vec<(u16, u32)>,
}

impl ExecState {
    /// Resets EXEC state for a fresh console boot.
    pub fn reset(&mut self) {
        self.phase = ExecPhase::Boot;
        self.header = CartHeader::default();
        self.frame_count = 0;
        self.title_frames = 0;
        self.prev_left = 0xFF;
        self.prev_right = 0xFF;
        self.rng_state = 0xA55A;
        self.sub_tick = 0;
        self.active_display = true;
        self.pending_callback = None;
        self.title_exit_ready = false;
        self.pending_input = None;
        self.timers = [(0, 0); 8];
        self.procs = [(0, 0, 0); 8];
        self.pending_procs = [0; 8];
        self.pending_proc_len = 0;
        self.pending_obj_cbs = [(0, 0, 0, 0, 0); 16];
        self.pending_obj_cb_len = 0;
        self.unhandled_calls.clear();
    }

    /// Loads periodic process entries `(addr, reload_lo, reload_hi_status)` from the cartridge's
    /// `$5002` process table.
    pub fn init_procs(&mut self, entries: [(u16, u16, u16); 8]) {
        self.procs = entries;
        self.pending_procs = [0; 8];
        self.pending_proc_len = 0;
    }

    /// Enqueues a process callback address if not already queued and space remains.
    pub fn push_pending_proc(&mut self, addr: u16) {
        let len = usize::from(self.pending_proc_len);
        if len >= self.pending_procs.len() || self.pending_procs[..len].contains(&addr) {
            return;
        }
        self.pending_procs[len] = addr;
        self.pending_proc_len += 1;
    }

    /// Pops the next queued process callback address in FIFO order.
    pub fn pop_pending_proc(&mut self) -> Option<u16> {
        let len = usize::from(self.pending_proc_len);
        if len == 0 {
            return None;
        }
        let next = self.pending_procs[0];
        for i in 1..len {
            self.pending_procs[i - 1] = self.pending_procs[i];
        }
        self.pending_procs[len - 1] = 0;
        self.pending_proc_len -= 1;
        Some(next)
    }

    /// Enqueues an EXEC object completion/collision callback `(addr, r0, r1, r2, r3)` if space
    /// remains and an identical entry is not already pending.
    pub fn push_pending_obj_cb(&mut self, entry: (u16, u16, u16, u16, u16)) {
        let len = usize::from(self.pending_obj_cb_len);
        if len >= self.pending_obj_cbs.len() || self.pending_obj_cbs[..len].contains(&entry) {
            return;
        }
        self.pending_obj_cbs[len] = entry;
        self.pending_obj_cb_len += 1;
    }

    /// Pops the next queued EXEC object callback in FIFO order.
    pub fn pop_pending_obj_cb(&mut self) -> Option<(u16, u16, u16, u16, u16)> {
        let len = usize::from(self.pending_obj_cb_len);
        if len == 0 {
            return None;
        }
        let next = self.pending_obj_cbs[0];
        for i in 1..len {
            self.pending_obj_cbs[i - 1] = self.pending_obj_cbs[i];
        }
        self.pending_obj_cbs[len - 1] = (0, 0, 0, 0, 0);
        self.pending_obj_cb_len -= 1;
        Some(next)
    }

    /// Advances periodic `$5002` process countdowns by one 20 Hz tick and queues all due callbacks.
    pub fn tick_procs(&mut self) {
        let mut due = [0u16; 8];
        let mut due_len = 0usize;
        for slot in &mut self.procs {
            if slot.0 != 0 && slot.2 > 0 {
                slot.2 -= 1;
                if slot.2 == 0 {
                    slot.2 = slot.1.max(1);
                    due[due_len] = slot.0;
                    due_len += 1;
                }
            }
        }
        for &addr in &due[..due_len] {
            self.push_pending_proc(addr);
        }
    }

    /// Schedules a timer/process callback `addr` to fire after `ticks` frames (replacing any
    /// existing slot for `addr` or filling the first empty slot).
    pub fn schedule_timer(&mut self, addr: u16, ticks: u16) {
        let delay = ticks.max(1);
        for slot in &mut self.timers {
            if slot.0 == addr || slot.0 == 0 {
                *slot = (addr, delay);
                return;
            }
        }
        self.timers[0] = (addr, delay);
    }

    /// Advances all active timers by one frame and returns the first expired callback address.
    pub fn tick_timers(&mut self) -> Option<u16> {
        let mut fired = None;
        for slot in &mut self.timers {
            if slot.0 != 0 && slot.1 > 0 {
                slot.1 -= 1;
                if slot.1 == 0 && fired.is_none() {
                    fired = Some(slot.0);
                    slot.0 = 0;
                }
            }
        }
        fired
    }

    /// Records a hit on an EXEC address that does not yet have a dedicated handler.
    pub fn note_unhandled(&mut self, addr: u16) {
        if let Some((_, count)) = self.unhandled_calls.iter_mut().find(|(a, _)| *a == addr) {
            *count = count.saturating_add(1);
        } else if self.unhandled_calls.len() < 128 {
            self.unhandled_calls.push((addr, 1));
        }
    }

    /// Advances the internal 16-bit LFSR RNG.
    pub fn next_rng(&mut self) -> u16 {
        let mut x = self.rng_state;
        if x == 0 {
            x = 0xACE1;
        }
        let bit = (x ^ (x >> 2) ^ (x >> 3) ^ (x >> 5)) & 1;
        x = (x >> 1) | (bit << 15);
        self.rng_state = x;
        x
    }
}

/// Reads a CP1610 `BIDECLE` (two consecutive low bytes `lo | (hi << 8)`) via a reader closure.
pub fn read_bidecle(mut read: impl FnMut(u16) -> u16, addr: u16) -> u16 {
    let lo = read(addr) & 0x00FF;
    let hi = read(addr.wrapping_add(1)) & 0x00FF;
    lo | (hi << 8)
}

/// Parses a cartridge header starting at `base` (normally `$5000`, or the address stored at `$02F0`).
pub fn parse_header_at(mut read: impl FnMut(u16) -> u16, base: u16) -> CartHeader {
    CartHeader {
        mob_pic_base: read_bidecle(&mut read, base),
        process_table: read_bidecle(&mut read, base.wrapping_add(0x02)),
        program_start: read_bidecle(&mut read, base.wrapping_add(0x04)),
        bg_pic_base: read_bidecle(&mut read, base.wrapping_add(0x06)),
        gram_pic_base: read_bidecle(&mut read, base.wrapping_add(0x08)),
        title_ptr: read_bidecle(&mut read, base.wrapping_add(0x0A)),
        flags: read(base.wrapping_add(0x0C)) & 0x03FF,
        border_ctrl: read(base.wrapping_add(0x0D)) & 0x03FF,
        display_mode: read(base.wrapping_add(0x0E)) & 0x03FF,
        color_stack: [
            (read(base.wrapping_add(0x0F)) & 0x0F) as u8,
            (read(base.wrapping_add(0x10)) & 0x0F) as u8,
            (read(base.wrapping_add(0x11)) & 0x0F) as u8,
            (read(base.wrapping_add(0x12)) & 0x0F) as u8,
        ],
        border_color: (read(base.wrapping_add(0x13)) & 0x0F) as u8,
        mob_gram_offsets: [
            read(base.wrapping_add(0x14)) & 0x03FF,
            read(base.wrapping_add(0x15)) & 0x03FF,
            read(base.wrapping_add(0x16)) & 0x03FF,
            read(base.wrapping_add(0x17)) & 0x03FF,
            read(base.wrapping_add(0x18)) & 0x03FF,
            read(base.wrapping_add(0x19)) & 0x03FF,
            read(base.wrapping_add(0x1A)) & 0x03FF,
            read(base.wrapping_add(0x1B)) & 0x03FF,
        ],
    }
}

/// Parses the standard `$5000`–`$5012` cartridge header.
pub fn parse_header(read: impl FnMut(u16) -> u16) -> CartHeader {
    parse_header_at(read, 0x5000)
}

/// Reads the cartridge's year and ASCII title string starting at `title_ptr`, returning
/// `(year, title_string, addr_after_nul)`.
pub fn read_title_string(mut read: impl FnMut(u16) -> u16, title_ptr: u16) -> (u16, String, u16) {
    let year_byte = read(title_ptr) & 0x00FF;
    let year = 1900u16.saturating_add(year_byte);
    let mut addr = title_ptr.wrapping_add(1);
    let mut title = String::new();
    for _ in 0..48 {
        let ch = (read(addr) & 0x00FF) as u8;
        addr = addr.wrapping_add(1);
        if ch == 0 {
            break;
        }
        if (0x20..=0x7E).contains(&ch) {
            title.push(ch as char);
        }
    }
    (year, title, addr)
}

/// Helper to return from a trapped EXEC routine to the caller via `R5` (`JR R5`).
#[inline]
pub fn return_r5(cpu: &mut Cp1610) {
    cpu.r[7] = cpu.r[5];
    cpu.interruptible = true;
}

impl Stateful for ExecState {
    fn state(&mut self, io: &mut StateIo) {
        let mut phase_byte = match self.phase {
            ExecPhase::Boot => 0u8,
            ExecPhase::PostTitleHook => 1,
            ExecPhase::TitleScreen => 2,
            ExecPhase::RunningGame => 3,
        };
        phase_byte.state(io);
        if io.loading() {
            self.phase = match phase_byte {
                1 => ExecPhase::PostTitleHook,
                2 => ExecPhase::TitleScreen,
                3 => ExecPhase::RunningGame,
                _ => ExecPhase::Boot,
            };
        }
        self.header.mob_pic_base.state(io);
        self.header.process_table.state(io);
        self.header.program_start.state(io);
        self.header.bg_pic_base.state(io);
        self.header.gram_pic_base.state(io);
        self.header.title_ptr.state(io);
        self.header.flags.state(io);
        self.header.border_ctrl.state(io);
        self.header.display_mode.state(io);
        self.header.color_stack.state(io);
        self.header.border_color.state(io);
        self.frame_count.state(io);
        self.title_frames.state(io);
        self.prev_left.state(io);
        self.prev_right.state(io);
        self.rng_state.state(io);
        self.sub_tick.state(io);
        self.active_display.state(io);
        let mut has_cb = self.pending_callback.is_some();
        let mut cb_addr = self.pending_callback.unwrap_or(0);
        has_cb.state(io);
        cb_addr.state(io);
        if io.loading() {
            self.pending_callback = if has_cb { Some(cb_addr) } else { None };
        }
        self.title_exit_ready.state(io);
        let mut has_inp = self.pending_input.is_some();
        let (mut inp_cb, mut inp_arg, mut inp_pl) = self.pending_input.unwrap_or((0, 0, 0));
        has_inp.state(io);
        inp_cb.state(io);
        inp_arg.state(io);
        inp_pl.state(io);
        if io.loading() {
            self.pending_input = if has_inp { Some((inp_cb, inp_arg, inp_pl)) } else { None };
        }
        for slot in &mut self.timers {
            slot.0.state(io);
            slot.1.state(io);
        }
        for slot in &mut self.procs {
            slot.0.state(io);
            slot.1.state(io);
            slot.2.state(io);
        }
        for slot in &mut self.pending_procs {
            slot.state(io);
        }
        self.pending_proc_len.state(io);
        for slot in &mut self.pending_obj_cbs {
            slot.0.state(io);
            slot.1.state(io);
            slot.2.state(io);
            slot.3.state(io);
            slot.4.state(io);
        }
        self.pending_obj_cb_len.state(io);
    }
}
