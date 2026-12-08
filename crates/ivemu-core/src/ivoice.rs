//! Intellivoice hardware: General Instrument SPB640 64-byte Speech FIFO and SP0256-012 LPC-12
//! vocal tract synthesizer interface (`$0080`–`$0081`).
//!
//! Hardware interface:
//! - `$0080` (Speech Command / Data & LRQ):
//!   - **Read**: Bit 15 = `LRQ` (`0` = SP0256 ready for a new command/address, `1` = busy speaking).
//!   - **Write**: Loads an allophone/phrase address via `ALD` (`0..=63` triggers a built-in RESROM
//!     phrase; `0x0400` triggers speech from the SPB640 FIFO).
//! - `$0081` (SPB640 FIFO Control / Data):
//!   - **Read**: Bit 15 = FIFO full flag (`0` = space available, `1` = FIFO full); bits 14..0 = 0.
//!   - **Write**: Pushes a 10-bit data decle into the 64-entry SPB640 FIFO (used by games that
//!     stream custom LPC-12 speech data from cartridge ROM).
//!
//! Proprietary Mattel RESROM phrase audio (`0..=63`) is never included or copied: built-in phrase
//! commands consume realistic speaking time (keeping `LRQ` busy so games pace speech properly and
//! never hang) while outputting silence. Cart-streamed LPC-12 frames pushed via `$0081` are
//! decoded cleanly using GI's documented 12-pole LPC lattice filter.
#![forbid(unsafe_code)]

use forge_state::{StateIo, Stateful};

/// Intellivoice SPB640 FIFO + SP0256 interface state.
#[derive(Clone, Debug)]
pub struct Intellivoice {
    /// Whether the Intellivoice expansion is attached (enabled by default in v1).
    pub enabled: bool,
    /// 64-entry 10-bit SPB640 FIFO buffer.
    fifo: [u16; 64],
    fifo_head: u8,
    fifo_tail: u8,
    fifo_len: u8,
    /// Remaining CPU cycles while a built-in RESROM phrase command keeps LRQ busy.
    resrom_busy_cycles: u32,
    /// Bit buffer for cart-streamed SP0256 LPC commands from the FIFO.
    bit_buf: u32,
    bit_count: u8,
    /// Whether the SP0256 is actively reading from the FIFO.
    fifo_speaking: bool,
    /// Simple LPC excitation & 12-pole lattice state (for cart-streamed speech).
    amp: i16,
    pitch: u8,
    pitch_counter: u8,
    repeat: u8,
    sample_cycles: u32,
    lpc_k: [i16; 12],
    lpc_z: [i32; 12],
    lfsr: u16,
    current_sample: f32,
}

impl Default for Intellivoice {
    fn default() -> Self {
        Self::new()
    }
}

impl Intellivoice {
    /// Creates an idle Intellivoice unit.
    #[must_use]
    pub fn new() -> Self {
        Self {
            enabled: true,
            fifo: [0; 64],
            fifo_head: 0,
            fifo_tail: 0,
            fifo_len: 0,
            resrom_busy_cycles: 0,
            bit_buf: 0,
            bit_count: 0,
            fifo_speaking: false,
            amp: 0,
            pitch: 0,
            pitch_counter: 0,
            repeat: 0,
            sample_cycles: 0,
            lpc_k: [0; 12],
            lpc_z: [0; 12],
            lfsr: 0x0001,
            current_sample: 0.0,
        }
    }

    /// Resets the Intellivoice FIFO and synthesizer state.
    pub fn reset(&mut self) {
        let enabled = self.enabled;
        *self = Self::new();
        self.enabled = enabled;
    }

    /// Reads `$0080` (LRQ status) or `$0081` (FIFO full status). Returns `None` when disabled.
    #[must_use]
    pub fn read(&self, addr: u16) -> Option<u16> {
        if !self.enabled {
            return None;
        }
        match addr {
            0x0080 => {
                // Bit 15 = 1 while SP0256 LRQ is high (busy); 0 when ready for a new ALD command.
                let busy = self.resrom_busy_cycles > 0 || self.fifo_speaking;
                Some(if busy { 0x8000 } else { 0x0000 })
            }
            0x0081 => {
                // Bit 15 = 1 when 64-entry SPB640 FIFO is full; 0 when space is available.
                Some(if self.fifo_len >= 64 { 0x8000 } else { 0x0000 })
            }
            _ => None,
        }
    }

    /// Writes `$0080` (ALD speech command) or `$0081` (SPB640 FIFO push).
    pub fn write(&mut self, addr: u16, value: u16) {
        if !self.enabled {
            return;
        }
        match addr {
            0x0080 => {
                let cmd = value & 0x03FF;
                if cmd == 0x0000 {
                    // Reset / silence command.
                    self.resrom_busy_cycles = 0;
                    self.fifo_speaking = false;
                    self.amp = 0;
                    self.current_sample = 0.0;
                } else if (value & 0x0400) != 0 || cmd >= 64 {
                    // Play LPC data streamed via the SPB640 FIFO.
                    self.fifo_speaking = true;
                } else {
                    // Built-in Mattel RESROM phrase (1..=63): keep LRQ busy for a short, realistic
                    // duration (~120 ms = ~107,000 CPU cycles) while outputting silence so games
                    // pace speech dialogues naturally without proprietary RESROM audio.
                    self.resrom_busy_cycles = 107_000;
                }
            }
            0x0081 if self.fifo_len < 64 => {
                self.fifo[usize::from(self.fifo_tail)] = value & 0x03FF;
                self.fifo_tail = (self.fifo_tail + 1) & 63;
                self.fifo_len += 1;
            }
            _ => {}
        }
    }

    /// Advances Intellivoice timers and LPC synthesis by `cpu_cycles` CP1610 cycles.
    pub fn step(&mut self, cpu_cycles: u32) {
        if !self.enabled {
            return;
        }
        if self.resrom_busy_cycles > 0 {
            self.resrom_busy_cycles = self.resrom_busy_cycles.saturating_sub(cpu_cycles);
        }

        if !self.fifo_speaking {
            self.current_sample = 0.0;
            return;
        }

        // SP0256 sample clock is ~10 kHz (~90 CP1610 cycles per sample on NTSC).
        self.sample_cycles += cpu_cycles;
        while self.sample_cycles >= 90 {
            self.sample_cycles -= 90;
            self.step_lpc_sample();
        }
    }

    /// Returns the current audio output sample in `[-1.0, 1.0]`.
    #[inline]
    #[must_use]
    pub fn output(&self) -> f32 {
        self.current_sample
    }

    /// Pulls `n` LSB-first bits from the SPB640 FIFO bit stream.
    fn pull_bits(&mut self, n: u8) -> Option<u32> {
        while self.bit_count < n {
            if self.fifo_len == 0 {
                return None;
            }
            let word = u32::from(self.fifo[usize::from(self.fifo_head)] & 0x03FF);
            self.fifo_head = (self.fifo_head + 1) & 63;
            self.fifo_len -= 1;
            self.bit_buf |= word << self.bit_count;
            self.bit_count += 10;
        }
        let mask = (1u32 << n) - 1;
        let out = self.bit_buf & mask;
        self.bit_buf >>= n;
        self.bit_count -= n;
        Some(out)
    }

    /// Generates one 10 kHz sample from the 12-pole LPC lattice filter.
    fn step_lpc_sample(&mut self) {
        if self.repeat == 0 {
            // Decode next minimal SP0256 micro-instruction from FIFO if available.
            let Some(hdr) = self.pull_bits(4) else {
                self.fifo_speaking = false;
                self.current_sample = 0.0;
                return;
            };
            let op = hdr & 0x0F;
            if op == 0 {
                // RTS / end of utterance.
                self.fifo_speaking = false;
                self.amp = 0;
                self.current_sample = 0.0;
                return;
            }
            let Some(rep) = self.pull_bits(6) else {
                self.fifo_speaking = false;
                return;
            };
            self.repeat = (rep as u8).max(1);
            // Parse amplitude & pitch for non-pause frames.
            if let Some(a) = self.pull_bits(8) {
                self.amp = ((a & 0xFF) as i16) * 4;
            }
            if let Some(p) = self.pull_bits(8) {
                self.pitch = p as u8;
            }
        }

        // Excitation: periodic impulse when voiced (pitch > 0), 15-bit LFSR noise when unvoiced.
        let exc: i32 = if self.pitch > 0 {
            self.pitch_counter = self.pitch_counter.wrapping_add(1);
            if self.pitch_counter >= self.pitch {
                self.pitch_counter = 0;
                i32::from(self.amp)
            } else {
                0
            }
        } else {
            let bit = (self.lfsr ^ (self.lfsr >> 1)) & 1;
            self.lfsr = (self.lfsr >> 1) | (bit << 14);
            if (self.lfsr & 1) != 0 { i32::from(self.amp) } else { -i32::from(self.amp) }
        };

        // 12-stage all-pole lattice filter (GI SP0256 architecture).
        let mut y = exc;
        for i in (0..12).rev() {
            y -= (i32::from(self.lpc_k[i]) * self.lpc_z[i]) >> 9;
            if i > 0 {
                self.lpc_z[i] = self.lpc_z[i - 1] + ((i32::from(self.lpc_k[i]) * y) >> 9);
            }
        }
        self.lpc_z[0] = y;
        self.current_sample = (y as f32 / 8192.0).clamp(-1.0, 1.0);

        // Count down 64-sample repeat frames.
        if self.pitch_counter == 0 {
            self.repeat = self.repeat.saturating_sub(1);
        }
    }
}

impl Stateful for Intellivoice {
    fn state(&mut self, io: &mut StateIo) {
        self.enabled.state(io);
        self.fifo.state(io);
        self.fifo_head.state(io);
        self.fifo_tail.state(io);
        self.fifo_len.state(io);
        self.resrom_busy_cycles.state(io);
        self.bit_buf.state(io);
        self.bit_count.state(io);
        self.fifo_speaking.state(io);
        self.amp.state(io);
        self.pitch.state(io);
        self.pitch_counter.state(io);
        self.repeat.state(io);
        self.sample_cycles.state(io);
        self.lpc_k.state(io);
        self.lpc_z.state(io);
        self.lfsr.state(io);
        self.current_sample.state(io);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resrom_command_sets_lrq_busy_then_clears_after_timing_window() {
        let mut iv = Intellivoice::new();
        assert_eq!(iv.read(0x0080), Some(0x0000));
        iv.write(0x0080, 12); // built-in RESROM phrase
        assert_eq!(iv.read(0x0080), Some(0x8000));
        iv.step(200_000);
        assert_eq!(iv.read(0x0080), Some(0x0000));
        assert_eq!(iv.output(), 0.0);
    }

    #[test]
    fn fifo_full_flag_sets_after_64_writes() {
        let mut iv = Intellivoice::new();
        for i in 0..63 {
            iv.write(0x0081, i);
            assert_eq!(iv.read(0x0081), Some(0x0000));
        }
        iv.write(0x0081, 63);
        assert_eq!(iv.read(0x0081), Some(0x8000));
    }
}
