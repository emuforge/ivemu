//! Built-in open-source Intellivision EXEC sound-effect and music sequencer.
//!
//! Written from scratch from observed PSG (`$01F0`–`$01FD`) register writes and cartridge sound
//! script formats across retail games (`guides/firmware.md`; zero Mattel EXEC bytes).
//!
//! State lives directly in Intellivision Scratchpad and System RAM so cartridges and EXEC routines
//! observe the same memory layout:
//! - `$0146`: active sound priority (`0` = idle)
//! - `$0148`: per-frame divider / music note countdown
//! - `$0149`: sound engine mode (`0x00` = idle, `0x02`/`0x06`/`0x08`/`0x0A` = music, `0x0C` = SFX)
//! - `$014A`: SFX bytecode wait countdown
//! - `$014B..=$0154`: per-frame tone/vibrato/volume modulation deltas
//! - `$0159`: caller parameter byte (`R0` on entry)
//! - `$035F`: active 16-bit sound/music script pointer
#![forbid(unsafe_code)]

use iv_cp1610::Bus as CpuBus;

use crate::bus::Bus;

/// Synthetic idle/end script address stored in `$035F` when playback finishes.
pub const SOUND_IDLE_PTR: u16 = 0x1A93;
/// Synthetic built-in click/tick pointer used by `$1607` / `$160A` (`$160E`).
pub const SOUND_CLICK_PTR: u16 = 0x160E;
/// Synthetic built-in low-buzz pointer used by `$1EB4`.
pub const SOUND_BUZZ_PTR: u16 = 0x1EB9;
/// Synthetic built-in 3-chord chime pointer used by `$1EBD` / `$1EC4`.
pub const SOUND_CHIME_PTR: u16 = 0x1EC8;
/// Synthetic built-in short beep pointer used by `$1ED5`.
pub const SOUND_BEEP_PTR: u16 = 0x1ED9;
/// Synthetic built-in 3-channel warble ring pointer used by `$1F1B` / `$1F1D`.
pub const SOUND_RING_PTR: u16 = 0x1F21;
/// Internal phase-2 address for `$1F21` warble ring.
const SOUND_RING_PHASE2_PTR: u16 = 0x1F29;
/// Internal end sentinel that silences PSG at the end of non-envelope built-in SFX.
const SOUND_STOP_PSG_PTR: u16 = 0x1F2E;

impl Bus {
    /// Writes a single PSG register (`0..=13`) through the bus so I/O writes match real EXEC.
    #[inline]
    fn write_psg(&mut self, reg: u8, val: u8) {
        self.write(0x01F0 + u16::from(reg), u16::from(val));
    }

    /// Silences all PSG sound channels and resets mixer to 3-tone enabled (`$38`).
    pub(crate) fn exec_silence_psg(&mut self) {
        for r in 0..14u8 {
            self.write_psg(r, 0x00);
        }
        self.write_psg(8, 0x38);
    }

    /// Starts an EXEC sound effect script (`$1BBB` / `$1BBE` / `$1BBF` / built-in effects) if
    /// `priority >= scratch[$0146]` (or `force`), initializing `$0145`, `$0146`, `$0148..=$0154`,
    /// `$0159`, and `$035F`.
    pub(crate) fn exec_start_sfx(
        &mut self,
        script_ptr: u16,
        priority: u8,
        param_r0: u8,
        force: bool,
    ) {
        if !force && priority < self.scratch_ram[0x46] {
            return;
        }
        self.scratch_ram[0x45] = 0x00;
        self.scratch_ram[0x46] = priority;
        self.scratch_ram[0x48] = 0x02;
        self.scratch_ram[0x49] = 0x0C;
        self.scratch_ram[0x4A] = 0x01;
        for b in &mut self.scratch_ram[0x4B..=0x54] {
            *b = 0;
        }
        self.scratch_ram[0x59] = param_r0;
        self.system_ram[0x015F] = script_ptr;
    }

    /// Starts an EXEC music sequence (`$1B27` mode `$02`, `$1B5D` mode `$06`, `$1B95` mode `$0A`).
    /// Boundary-verified against Carnival, Donkey Kong, Donkey Kong Junior, Dragonfire, and
    /// Frogger: silences PSG and sets `$0148 = 2`, `$0149 = mode`, `$035F = script_ptr` without
    /// modifying `$014A..=$0154`.
    pub(crate) fn exec_start_music(&mut self, script_ptr: u16, mode: u8) {
        self.exec_silence_psg();
        self.scratch_ram[0x48] = 0x02;
        self.scratch_ram[0x49] = mode;
        self.system_ram[0x015F] = script_ptr;
    }

    /// Advances the EXEC sound/music sequencer by one frame (`$1ABD` and VBlank ISR).
    pub(crate) fn tick_exec_sound(&mut self) {
        let mode = self.scratch_ram[0x49];
        if mode == 0 {
            self.scratch_ram[0x48] = self.scratch_ram[0x48].wrapping_sub(1);
            return;
        }

        // Apply per-frame tone vibrato / sweep deltas ($014B..$0154) when SFX mode is active.
        if mode == 0x0C {
            self.apply_sound_modulation();
        }

        match mode {
            0x0C => self.tick_sfx_bytecode(),
            0x02 | 0x06 | 0x08 | 0x0A => self.tick_music_player(mode),
            _ => {
                self.scratch_ram[0x48] = self.scratch_ram[0x48].wrapping_sub(1);
            }
        }
    }

    /// Applies per-frame tone sweep (`$014B`) and vibrato (`$014E`, `$0150`) / volume (`$0152`)
    /// deltas observed in AD&D and Mission X sound effects.
    fn apply_sound_modulation(&mut self) {
        // Channel A tone sweep ($014B).
        let da = self.scratch_ram[0x4B] as i8;
        if da != 0 {
            let cur = u16::from(self.psg.read(0)) | (u16::from(self.psg.read(4) & 0x0F) << 8);
            let next = cur.wrapping_add(i16::from(da) as u16) & 0x0FFF;
            self.write_psg(0, (next & 0xFF) as u8);
            self.write_psg(4, ((next >> 8) & 0x0F) as u8);
        }
        // Channel B vibrato ($014E, flips sign each frame as seen in Mission X).
        let db = self.scratch_ram[0x4E] as i8;
        if db != 0 {
            let cur = u16::from(self.psg.read(1)) | (u16::from(self.psg.read(5) & 0x0F) << 8);
            let next = cur.wrapping_add(i16::from(db) as u16) & 0x0FFF;
            self.write_psg(1, (next & 0xFF) as u8);
            self.write_psg(5, ((next >> 8) & 0x0F) as u8);
            self.scratch_ram[0x4E] = db.wrapping_neg() as u8;
        }
        // Channel C vibrato ($0150, flips sign each frame as seen in Mission X).
        let dc = self.scratch_ram[0x50] as i8;
        if dc != 0 {
            let cur = u16::from(self.psg.read(2)) | (u16::from(self.psg.read(6) & 0x0F) << 8);
            let next = cur.wrapping_add(i16::from(dc) as u16) & 0x0FFF;
            self.write_psg(2, (next & 0xFF) as u8);
            self.write_psg(6, ((next >> 8) & 0x0F) as u8);
            self.scratch_ram[0x50] = dc.wrapping_neg() as u8;
        }
        // Noise period sweep ($0151, observed in Royal Dealer: $FE decrements R9 by 1/2 per tick).
        let dn = self.scratch_ram[0x51] as i8;
        if dn != 0 && (self.exec_state.frame_count & 1) == 0 {
            let step = if dn > 0 { (dn + 1) >> 1 } else { (dn - 1) / 2 };
            let cur = self.psg.read(9) as i16;
            let next = (cur + i16::from(step)).clamp(1, 31) as u8;
            self.write_psg(9, next);
        }
    }

    /// Steps EXEC's mode `$0C` sound-effect bytecode interpreter (`$035F`).
    fn tick_sfx_bytecode(&mut self) {
        // Initial 2-frame startup delay stored in $0148.
        if self.scratch_ram[0x48] > 1 {
            self.scratch_ram[0x48] -= 1;
            return;
        }
        let rem = self.scratch_ram[0x4A];
        if rem > 1 {
            self.scratch_ram[0x4A] = rem - 1;
            return;
        }
        self.scratch_ram[0x4A] = 0;

        let mut ptr = self.system_ram[0x015F];
        match ptr {
            SOUND_IDLE_PTR | 0 => {
                // End of SFX: clear sequencer state WITHOUT silencing PSG so hardware envelopes
                // and fire-and-forget effects (Fathom, Biplanes, Armor Battle) play out naturally.
                self.scratch_ram[0x46] = 0;
                self.scratch_ram[0x49] = 0;
                self.scratch_ram[0x4A] = 0;
                self.system_ram[0x015F] = SOUND_IDLE_PTR;
                return;
            }
            SOUND_STOP_PSG_PTR => {
                self.exec_silence_psg();
                self.scratch_ram[0x46] = 0;
                self.scratch_ram[0x49] = 0;
                self.scratch_ram[0x4A] = 0;
                self.system_ram[0x015F] = SOUND_IDLE_PTR;
                return;
            }
            SOUND_CLICK_PTR => {
                // Built-in short click/tick ($1607 / $160A), observed in Crazy Clones:
                // R3=$80, R8=$3E, R9=$01, R0=$18, R11=$30 (envelope-decayed) for 5 frames.
                self.write_psg(0, 0x18);
                self.write_psg(3, 0x80);
                self.write_psg(4, 0x00);
                self.write_psg(7, 0x00);
                self.write_psg(8, 0x3E);
                self.write_psg(9, 0x01);
                self.write_psg(10, 0x00);
                self.write_psg(11, 0x30);
                self.scratch_ram[0x4A] = 5;
                self.system_ram[0x015F] = SOUND_IDLE_PTR;
                return;
            }
            SOUND_CHIME_PTR => {
                // Built-in 3-chord decaying chime ($1EBD / $1EC4), synthesized from observed
                // Frogger/Carnival/Auto Racing/Royal Dealer PSG output (R0=$18, R1=$30, R2=$60,
                // R3=$33, R10=$08 sawtooth for 30 frames, then silenced).
                self.write_psg(0, 0x18);
                self.write_psg(1, 0x30);
                self.write_psg(2, 0x60);
                self.write_psg(3, 0x33);
                self.write_psg(4, 0x00);
                self.write_psg(5, 0x00);
                self.write_psg(6, 0x00);
                self.write_psg(7, 0x00);
                self.write_psg(8, 0x38);
                self.write_psg(9, 0x01);
                self.write_psg(10, 0x08);
                self.write_psg(11, 0x30);
                self.write_psg(12, 0x30);
                self.write_psg(13, 0x30);
                self.scratch_ram[0x4A] = 30;
                self.system_ram[0x015F] = SOUND_STOP_PSG_PTR;
                return;
            }
            SOUND_BEEP_PTR => {
                // Built-in short high click/beep ($1ED5).
                self.write_psg(0, 0x40);
                self.write_psg(4, 0x01);
                self.write_psg(8, 0x3E);
                self.write_psg(11, 0x0E);
                self.write_psg(12, 0x00);
                self.write_psg(13, 0x00);
                self.scratch_ram[0x4A] = 6;
                self.system_ram[0x015F] = SOUND_STOP_PSG_PTR;
                return;
            }
            SOUND_BUZZ_PTR => {
                // Built-in low buzz/alert ($1EB4).
                self.write_psg(0, 0xA0);
                self.write_psg(4, 0x02);
                self.write_psg(8, 0x3E);
                self.write_psg(11, 0x0C);
                self.write_psg(12, 0x00);
                self.write_psg(13, 0x00);
                self.scratch_ram[0x4A] = 8;
                self.system_ram[0x015F] = SOUND_STOP_PSG_PTR;
                return;
            }
            SOUND_RING_PTR => {
                // Built-in 3-channel warble ring ($1F1B / $1F1D), observed in Crazy Clones:
                // Phase 1: R0=$28, R1=$29, R2=$2A, R8=$38, R11..R13=$0D for 2 ticks.
                self.write_psg(0, 0x28);
                self.write_psg(1, 0x29);
                self.write_psg(2, 0x2A);
                self.write_psg(4, 0x00);
                self.write_psg(5, 0x00);
                self.write_psg(6, 0x00);
                self.write_psg(8, 0x38);
                self.write_psg(11, 0x0D);
                self.write_psg(12, 0x0D);
                self.write_psg(13, 0x0D);
                self.scratch_ram[0x4A] = 2;
                self.system_ram[0x015F] = SOUND_RING_PHASE2_PTR;
                return;
            }
            SOUND_RING_PHASE2_PTR => {
                // Phase 2: R0=$30, R11..R13=$0B for 1 tick; loop `$0159` times then silence.
                self.write_psg(0, 0x30);
                self.write_psg(11, 0x0B);
                self.write_psg(12, 0x0B);
                self.write_psg(13, 0x0B);
                self.scratch_ram[0x4A] = 1;
                let left = self.scratch_ram[0x59].saturating_sub(1);
                self.scratch_ram[0x59] = left;
                self.system_ram[0x015F] =
                    if left > 0 { SOUND_RING_PTR } else { SOUND_STOP_PSG_PTR };
                return;
            }
            _ => {}
        }

        if ptr < 0x4800 || !self.cartridge.is_mapped(ptr) {
            self.scratch_ram[0x46] = 0;
            self.scratch_ram[0x49] = 0;
            return;
        }

        // Interpret bytecode commands until a Wait or End command is reached.
        for _ in 0..32 {
            let Some(raw) = self.cartridge.read(ptr) else {
                self.scratch_ram[0x46] = 0;
                self.scratch_ram[0x49] = 0;
                break;
            };
            let w = raw & 0x03FF;
            ptr = ptr.wrapping_add(1);
            let op = w & 0x000F;

            match op {
                // Set Tone A (0x0), Tone B (0x8), or Tone C (0x4): 2-word command.
                // Bits 5..4 = period bits 11..10; next word = period bits 9..0;
                // bits 9..6 = channel volume (if non-zero).
                0x0 | 0x4 | 0x8 => {
                    let ch: u8 = match op {
                        0x0 => 0,
                        0x8 => 1,
                        _ => 2,
                    };
                    let low10 = self.cartridge.read(ptr).unwrap_or(0) & 0x03FF;
                    ptr = ptr.wrapping_add(1);
                    let period = (((w >> 4) & 0x03) << 10) | low10;
                    self.write_psg(ch, (period & 0xFF) as u8);
                    self.write_psg(4 + ch, ((period >> 8) & 0x0F) as u8);
                    let vol = ((w >> 6) & 0x0F) as u8;
                    if vol != 0 {
                        self.write_psg(11 + ch, vol);
                    }
                }
                // Set tone vibrato / sweep delta (0x1): 2-word command.
                // `next & 3` selects channel (0=$014B Tone A sweep, 2=$014E Tone B, 1=$0150 Tone C);
                // `(next >> 2) & 0xFF` is the signed 8-bit delta (verified in Frogger `$5920`:
                // `001 104` -> `$4B = $41`, sweeping Tone A by `+$41`/frame).
                0x1 => {
                    let arg = self.cartridge.read(ptr).unwrap_or(0) & 0x03FF;
                    ptr = ptr.wrapping_add(1);
                    let target = arg & 0x03;
                    let delta = ((arg >> 2) & 0xFF) as u8;
                    match target {
                        0 => self.scratch_ram[0x4B] = delta,
                        2 => self.scratch_ram[0x4E] = delta,
                        1 => self.scratch_ram[0x50] = delta,
                        _ => {}
                    }
                }
                // Set channel volume directly (0x5): 1-word command.
                // Bits 5..4 select channel: 0=A, 1=C, 2=B; bits 9..6 = volume 0..15.
                0x5 => {
                    let ch: u8 = match (w >> 4) & 0x03 {
                        0 => 0,
                        1 => 2,
                        _ => 1,
                    };
                    let vol = ((w >> 6) & 0x0F) as u8;
                    self.write_psg(11 + ch, vol);
                }
                // Opcode 0x7: either 1-word envelope channel enable (`w & 0x3F == 0x37`: bits 7,
                // 8, 9 enable PSG hardware envelope `$30` on channels A, B, C, verified in Frogger
                // `$591C`/`$5946`) or 3-word loop/jump target bidecle.
                0x7 => {
                    if (w & 0x003F) == 0x0037 {
                        if (w & 0x0080) != 0 {
                            self.write_psg(11, 0x30);
                        }
                        if (w & 0x0100) != 0 {
                            self.write_psg(12, 0x30);
                        }
                        if (w & 0x0200) != 0 {
                            self.write_psg(13, 0x30);
                        }
                        self.write_psg(9, self.psg.read(9).max(1));
                    } else {
                        ptr = ptr.wrapping_add(2);
                    }
                }
                // Mixer register R8 (0x9): 1-word command; bits 9..4 = 6-bit mixer byte.
                0x9 => {
                    self.write_psg(8, ((w >> 4) & 0x3F) as u8);
                }
                // Short Wait (`w & 0x3F == 0x2B`) or Envelope Shape R10 (`w & 0x3F == 0x0B`).
                0xB => {
                    if (w & 0x003F) == 0x000B {
                        let shape = ((w >> 6) & 0x0F) as u8;
                        self.write_psg(10, shape);
                    } else {
                        let ticks = (((w >> 6) & 0x0F) + 1) as u8;
                        self.scratch_ram[0x4A] = ticks;
                        break;
                    }
                }
                // Envelope period R3/R7 (0xC): 2-word 16-bit period command.
                // `R3 = next & 0xFF`; `R7 = (((w >> 4) & 0x3F) << 2) | ((next >> 8) & 0x03)`
                // (verified in Frogger `$591D`: `3CC 222` -> `R3=$22, R7=$F2`; `$5943`: `00C 180`
                // -> `R3=$80, R7=$01`).
                0xC => {
                    let arg = self.cartridge.read(ptr).unwrap_or(0) & 0x03FF;
                    ptr = ptr.wrapping_add(1);
                    let lo = (arg & 0xFF) as u8;
                    let hi = ((((w >> 4) & 0x3F) << 2) | ((arg >> 8) & 0x03)) as u8;
                    self.write_psg(3, lo);
                    self.write_psg(7, hi);
                }
                // Noise period R9 (0xD): 1-word command; bits 9..5 = 5-bit noise period.
                0xD => {
                    let noise = ((w >> 5) & 0x1F) as u8;
                    self.write_psg(9, noise.max(1));
                }
                // Long wait (0x8F) or End sound (`0x0CF` keep PSG ringing; `0x2CF` silence PSG).
                0xF => {
                    if (w & 0x00FF) == 0x008F {
                        let dur = (self.cartridge.read(ptr).unwrap_or(0) & 0x00FF) as u8;
                        ptr = ptr.wrapping_add(1);
                        self.scratch_ram[0x4A] = dur.saturating_add(1).max(1);
                        break;
                    } else if (w & 0x00FF) == 0x00CF {
                        // Bit 9 (`0x2CF`, verified in Frogger `$5924`/`$5949`) silences the PSG;
                        // `0x0CF` (verified in Fathom & Biplanes) leaves PSG latched so hardware
                        // envelopes decay naturally.
                        if (w & 0x0200) != 0 {
                            self.exec_silence_psg();
                        }
                        self.scratch_ram[0x46] = 0;
                        self.scratch_ram[0x49] = 0;
                        self.scratch_ram[0x4A] = 0;
                        ptr = SOUND_IDLE_PTR;
                        break;
                    } else {
                        self.scratch_ram[0x4A] = 4;
                        break;
                    }
                }
                // Other modulation/parameter commands: consume safely.
                _ => {}
            }
        }
        self.system_ram[0x015F] = ptr;
    }

    /// Steps EXEC's music player (modes `$02`, `$06`, `$08`, `$0A`, started by `$1B27`/`$1B5D`/
    /// `$1B95`). Uses standard 12-TET chromatic periods calibrated to observed PSG output
    /// (note `6` -> `$025D`, `11` -> `$01C5`, `18` -> `$012E`).
    fn tick_music_player(&mut self, mode: u8) {
        if self.scratch_ram[0x48] > 1 {
            self.scratch_ram[0x48] -= 1;
            return;
        }
        // Staccato release gap between articulated notes.
        if mode == 0x08 {
            self.write_psg(11, 0);
            self.write_psg(12, 0);
            self.write_psg(13, 0);
            self.scratch_ram[0x48] = 2;
            self.scratch_ram[0x49] = 0x06;
            return;
        }

        let ptr = self.system_ram[0x015F];
        let Some(raw) = self.cartridge.read(ptr) else {
            self.exec_silence_psg();
            self.scratch_ram[0x49] = 0;
            return;
        };
        let w = raw & 0x03FF;
        if w == 0 {
            self.exec_silence_psg();
            self.scratch_ram[0x46] = 0;
            self.scratch_ram[0x49] = 0;
            return;
        }
        self.system_ram[0x015F] = ptr.wrapping_add(1);

        let note = (w >> 4) & 0x3F;
        let dur_code = w & 0x0F;
        let base_p = note_to_psg_period(note);
        self.write_psg(8, 0x38);
        self.write_psg(0, (base_p & 0xFF) as u8);
        self.write_psg(4, ((base_p >> 8) & 0x0F) as u8);

        if mode == 0x0A {
            // Mode $0A ($1B95, verified in Frogger): 3-octave chord driven by hardware single-shot
            // decay envelope (R3=$00, R7=$20, R10=$00 re-triggered per note, R11..R13=$3F).
            let p_b = (base_p >> 1).max(1);
            let p_c = (base_p >> 2).max(1);
            self.write_psg(1, (p_b & 0xFF) as u8);
            self.write_psg(5, ((p_b >> 8) & 0x0F) as u8);
            self.write_psg(2, (p_c & 0xFF) as u8);
            self.write_psg(6, ((p_c >> 8) & 0x0F) as u8);
            self.write_psg(3, 0x00);
            self.write_psg(7, 0x20);
            self.write_psg(10, 0x00);
            self.write_psg(11, 0x3F);
            self.write_psg(12, 0x3F);
            self.write_psg(13, 0x3F);
        } else if mode == 0x06 {
            let p_b = (base_p >> 1).max(1);
            let p_c = (base_p >> 2).max(1);
            self.write_psg(1, (p_b & 0xFF) as u8);
            self.write_psg(5, ((p_b >> 8) & 0x0F) as u8);
            self.write_psg(2, (p_c & 0xFF) as u8);
            self.write_psg(6, ((p_c >> 8) & 0x0F) as u8);
            self.write_psg(11, 0x0F);
            self.write_psg(12, 0x0F);
            self.write_psg(13, 0x0F);
        } else {
            self.write_psg(11, 0x0F);
        }

        let (ticks, next_mode) = match dur_code {
            0x02 => (16u8, mode),
            0x04 => (4u8, mode),
            0x05 => (8u8, mode),
            0x06 => (16u8, mode),
            0x07 => (32u8, mode),
            0x08 => (64u8, mode),
            0x0A => (10u8, if mode == 0x06 { 0x08 } else { mode }),
            d => (((d * 2).clamp(4, 48)) as u8, mode),
        };
        self.scratch_ram[0x48] = ticks;
        self.scratch_ram[0x49] = next_mode;
    }
}

/// Converts a 6-bit EXEC music note index into a 12-bit AY-3-8914 tone period using 12-TET
/// equal temperament calibrated to observed EXEC output (`6 -> $025D`, `11 -> $01C5`,
/// `14 -> $017D`, `16 -> $0153`, `18 -> $012E`, `19 -> $011D`, `21 -> $00FE`).
#[must_use]
pub fn note_to_psg_period(note: u16) -> u16 {
    (604.6 * 2.0f64.powf((6.0 - f64::from(note)) / 12.0)).round().clamp(8.0, 4095.0) as u16
}
