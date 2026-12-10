//! General Instrument AY-3-8900 Standard Television Interface Circuit (STIC).
//!
//! Renders the 20×12 card BACKTAB (`$0200`–`$02EF`), 8 hardware MOBs (sprites), Color Stack,
//! Foreground/Background, and Colored Squares modes, horizontal/vertical fine scrolling
//! (`$0030`–`$0031`), border extension (`$0032`), display enable handshake (`$0020`), and exact
//! pixel-level MOB-to-MOB, MOB-to-background, and MOB-to-border collision detection.
//!
//! Output framebuffer is `352 × 224` (`RGBA8`):
//! - Active playfield: `160` STIC pixels wide (doubled horizontally to `320` output pixels for
//!   proper 4:3 aspect) × `192` half-lines tall (`96` STIC rows, giving 1:1 vertical resolution
//!   for double-vertical-resolution `YRES = 1` MOBs).
//! - Border: `8` STIC pixels (`16` output pixels) on the left and right, and `8` STIC rows (`16`
//!   scanlines) on the top and bottom.
#![forbid(unsafe_code)]

use forge_state::{StateIo, Stateful};

use crate::palette;

/// Output framebuffer width in pixels (`16` left border + `320` active + `16` right border).
pub const WIDTH: usize = 352;

/// Output framebuffer height in pixels (`16` top border + `192` active + `16` bottom border).
pub const HEIGHT: usize = 224;

/// Active playfield width in STIC pixels (`20` cards × `8` pixels).
const PLAY_W: usize = 160;

/// Active playfield height in half-lines (`12` cards × `16` half-lines).
const PLAY_H: usize = 192;

/// Left/right border in output pixels (`8` STIC pixels × 2).
const BORDER_X_OUT: usize = 16;

/// Top/bottom border in output scanlines (`8` STIC rows × 2).
const BORDER_Y_OUT: usize = 16;

/// Video region standard.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Region {
    /// NTSC (59.92 Hz, 894.886 kHz CPU, 14,934 CPU cycles/frame).
    #[default]
    Ntsc,
    /// PAL (50.08 Hz, 1.0 MHz CPU, 19,968 CPU cycles/frame).
    Pal,
}

impl Region {
    /// CP1610 CPU cycles per video frame.
    #[must_use]
    pub const fn cycles_per_frame(self) -> u32 {
        match self {
            Self::Ntsc => 14_934,
            Self::Pal => 19_968,
        }
    }

    /// CPU clock frequency in Hz.
    #[must_use]
    pub const fn cpu_hz(self) -> f64 {
        match self {
            Self::Ntsc => 3_579_545.0 / 4.0,
            Self::Pal => 1_000_000.0,
        }
    }

    /// VBlank Period 1 window (cycles from frame start during which STIC registers
    /// `$0000`–`$003F` are accessible to the CPU, even when the display is blanked).
    #[must_use]
    pub const fn vblank1_cycles(self) -> u32 {
        match self {
            Self::Ntsc => 2_900,
            Self::Pal => 3_600,
        }
    }

    /// Full VBlank window (VBlank Period 1 + Period 2, cycles from frame start during which
    /// `SR1` is asserted and GRAM/GROM are accessible to the CPU while display is active).
    #[must_use]
    pub const fn vblank_cycles(self) -> u32 {
        match self {
            Self::Ntsc => 3_791,
            Self::Pal => 4_800,
        }
    }
}

/// AY-3-8900 STIC state and framebuffer.
#[derive(Clone, Debug)]
pub struct Stic {
    /// Active video region (NTSC or PAL).
    pub region: Region,
    /// Raw STIC registers `$0000`–`$003F`:
    /// - `$00`–`$07`: MOB X registers (11 bits)
    /// - `$08`–`$0F`: MOB Y registers (12 bits)
    /// - `$10`–`$17`: MOB Attribute registers (14 bits)
    /// - `$18`–`$1F`: MOB Collision registers (10 bits)
    /// - `$28`–`$2B`: Color Stack 0..3 (4 bits)
    /// - `$2C`: Border Color (4 bits)
    /// - `$30`: Horizontal Delay (3 bits)
    /// - `$31`: Vertical Delay (3 bits)
    /// - `$32`: Border Extension (2 bits)
    pub regs: [u16; 0x40],
    /// Whether active display was enabled by a write to `$0020` during this frame's VBlank.
    pub display_enabled: bool,
    /// Display mode: `false` = Color Stack (selected by reading `$0021`), `true` =
    /// Foreground/Background (selected by writing `$0021`).
    pub fg_bg_mode: bool,
    /// Latched VBlank `SR1` interrupt pending flag (set at start of VBlank, cleared on CPU `IAK`
    /// or when VBlank ends).
    pub irq_pending: bool,
    /// Latched register snapshot taken at the end of VBlank for rendering active display.
    latched_regs: [u16; 0x40],
    latched_display_enabled: bool,
    latched_fg_bg_mode: bool,
    /// Rendered `RGBA8` framebuffer (`WIDTH * HEIGHT * 4` bytes).
    framebuffer: Vec<u8>,
}

impl Stic {
    /// Creates a freshly reset STIC for `region`.
    #[must_use]
    pub fn new(region: Region) -> Self {
        Self {
            region,
            regs: [0; 0x40],
            display_enabled: false,
            fg_bg_mode: false,
            irq_pending: false,
            latched_regs: [0; 0x40],
            latched_display_enabled: false,
            latched_fg_bg_mode: false,
            framebuffer: vec![0; WIDTH * HEIGHT * 4],
        }
    }

    /// Resets the STIC registers and blanking state.
    pub fn reset(&mut self) {
        self.regs = [0; 0x40];
        self.display_enabled = false;
        self.fg_bg_mode = false;
        self.irq_pending = false;
        self.latched_regs = [0; 0x40];
        self.latched_display_enabled = false;
        self.latched_fg_bg_mode = false;
        self.framebuffer.fill(0);
    }

    /// Returns the rendered `RGBA8` framebuffer (`WIDTH * HEIGHT * 4` bytes).
    #[must_use]
    pub fn framebuffer(&self) -> &[u8] {
        &self.framebuffer
    }

    /// Called at the start of VBlank (frame cycle 0): asserts `SR1` (`INTRM`).
    pub fn start_vblank(&mut self) {
        self.irq_pending = true;
    }

    /// Latches STIC display registers at the end of VBlank, consumes the `$0020` display-enable
    /// handshake latch for this frame, and clears any unacknowledged `SR1`.
    pub fn end_vblank(&mut self) {
        self.irq_pending = false;
        self.latched_regs = self.regs;
        self.latched_display_enabled = self.display_enabled;
        self.display_enabled = false;
        self.latched_fg_bg_mode = self.fg_bg_mode;
    }

    /// Returns `true` if active display was enabled on the last VBlank latch. When `false`
    /// (screen blanked during initialization), the STIC does not fetch video memory and the CPU
    /// has unrestricted access to STIC registers, GRAM, and GROM.
    #[inline]
    #[must_use]
    pub fn is_display_active(&self) -> bool {
        self.latched_display_enabled
    }

    /// Reads a STIC register (`addr & 0x3F`).
    ///
    /// Reading `$0021` selects Color Stack mode. Reading outside VBlank returns open-bus (`0xFFFF`)
    /// except when VBlank gating is bypassed.
    pub fn read(&mut self, addr: u16, in_vblank: bool) -> u16 {
        let reg = usize::from(addr & 0x3F);
        if !in_vblank {
            return 0xFFFF;
        }
        if reg == 0x21 {
            // Reading $0021 selects Color Stack mode.
            self.fg_bg_mode = false;
            return 0x3FFF;
        }
        let mask = reg_read_mask(reg);
        (self.regs[reg] & mask) | (!mask & 0x3FFF)
    }

    /// Writes a STIC register (`addr & 0x3F`).
    ///
    /// Writing `$0020` enables active display for this frame. Writing `$0021` selects
    /// Foreground/Background mode.
    pub fn write(&mut self, addr: u16, value: u16, in_vblank: bool) {
        if !in_vblank {
            return;
        }
        let reg = usize::from(addr & 0x3F);
        match reg {
            0x00..=0x07 => self.regs[reg] = value & 0x07FF,
            0x08..=0x0F => self.regs[reg] = value & 0x0FFF,
            0x10..=0x17 => self.regs[reg] = value & 0x3FFF,
            0x18..=0x1F => {
                // Collision registers can be cleared (or written) by software during VBlank.
                // Self-collision bit `1 << i` is always 0.
                let mob = reg - 0x18;
                self.regs[reg] = (value & 0x03FF) & !(1u16 << mob);
            }
            0x20 => self.display_enabled = true,
            0x21 => self.fg_bg_mode = true,
            0x28..=0x2C => self.regs[reg] = value & 0x000F,
            0x30 | 0x31 => self.regs[reg] = value & 0x0007,
            0x32 => self.regs[reg] = value & 0x0003,
            _ => {}
        }
    }

    /// Renders the complete frame from `backtab` (`$0200`–`$02EF`, 240 words), `grom` (2048 bytes),
    /// and `gram` (512 bytes), and updates MOB collision registers (`$0018`–`$001F`).
    pub fn render_frame(&mut self, backtab: &[u16; 240], grom: &[u8; 2048], gram: &[u8; 512]) {
        let border_color = (self.latched_regs[0x2C] & 0x0F) as u8;
        let border_rgba = palette::rgba(border_color);

        // Fill entire framebuffer with the border color first.
        for px in self.framebuffer.as_chunks_mut::<4>().0 {
            *px = border_rgba;
        }

        if !self.latched_display_enabled {
            return;
        }

        let delay_x = (self.latched_regs[0x30] & 0x07) as usize;
        let delay_y = ((self.latched_regs[0x31] & 0x07) as usize) * 2; // in half-lines
        let ext = self.latched_regs[0x32] & 0x03;
        let mask_left = (ext & 0x01) != 0;
        let mask_top = (ext & 0x02) != 0;

        // Playfield color buffer (`PLAY_W * PLAY_H`) and foreground-pixel mask for MOB priority
        // and MOB-to-background collision detection.
        let mut bg_color = [border_color; PLAY_W * PLAY_H];
        let mut bg_fg = [false; PLAY_W * PLAY_H];

        // 1. Render 20x12 BACKTAB cards into the scrolled playfield.
        let mut cs_idx: usize = 0;
        for row in 0..12usize {
            for col in 0..20usize {
                let word = backtab[row * 20 + col];
                let base_x = col * 8 + delay_x;
                let base_y = row * 16 + delay_y;

                if !self.latched_fg_bg_mode {
                    // Color Stack mode (or Colored Squares when bit 12=1 and bit 11=0).
                    let is_gram = (word & 0x0800) != 0;
                    let bit12 = (word & 0x1000) != 0;

                    if !is_gram && bit12 {
                        // Colored Squares mode: four 4x4 (4x8 half-line) quadrants.
                        let cs_color = (self.latched_regs[0x28 + cs_idx] & 0x0F) as u8;
                        let quads = [
                            (word & 0x0007) as u8,
                            ((word >> 3) & 0x0007) as u8,
                            ((word >> 6) & 0x0007) as u8,
                            (((word >> 9) & 0x0003) | ((word >> 11) & 0x0004)) as u8,
                        ];
                        for py in 0..16usize {
                            let sy = base_y + py;
                            if sy >= PLAY_H {
                                continue;
                            }
                            let qy = usize::from(py >= 8);
                            for px in 0..8usize {
                                let sx = base_x + px;
                                if sx >= PLAY_W {
                                    continue;
                                }
                                let qx = usize::from(px >= 4);
                                let qc = quads[qy * 2 + qx];
                                let idx = sy * PLAY_W + sx;
                                if qc == 7 {
                                    bg_color[idx] = cs_color;
                                    bg_fg[idx] = false;
                                } else {
                                    bg_color[idx] = qc;
                                    bg_fg[idx] = true;
                                }
                            }
                        }
                    } else {
                        // Standard Color Stack card.
                        if (word & 0x2000) != 0 {
                            cs_idx = (cs_idx + 1) & 3;
                        }
                        let bg = (self.latched_regs[0x28 + cs_idx] & 0x0F) as u8;
                        let fg = ((word & 0x0007) | ((word >> 9) & 0x0008)) as u8;
                        let card = if is_gram {
                            ((word >> 3) & 0x3F) as usize
                        } else {
                            ((word >> 3) & 0xFF) as usize
                        };
                        draw_card_to_playfield(
                            &mut bg_color,
                            &mut bg_fg,
                            base_x,
                            base_y,
                            fg,
                            bg,
                            is_gram,
                            card,
                            grom,
                            gram,
                        );
                    }
                } else {
                    // Foreground/Background mode.
                    let fg = (word & 0x0007) as u8;
                    let bg = (((word >> 9) & 0x0003)
                        | ((word >> 11) & 0x0004)
                        | ((word >> 9) & 0x0008)) as u8;
                    let is_gram = (word & 0x0800) != 0;
                    let card = ((word >> 3) & 0x3F) as usize;
                    draw_card_to_playfield(
                        &mut bg_color,
                        &mut bg_fg,
                        base_x,
                        base_y,
                        fg,
                        bg,
                        is_gram,
                        card,
                        grom,
                        gram,
                    );
                }
            }
        }

        // Apply border extension masking (left 8px column and/or top 8 rows = 16 half-lines).
        let min_x = if mask_left { 8 } else { 0 };
        let min_y = if mask_top { 16 } else { 0 };
        let max_x = PLAY_W - 1; // Column 159 is border on NTSC STIC (159 visible active cols)
        let max_y = PLAY_H;

        for sy in 0..PLAY_H {
            for sx in 0..PLAY_W {
                if sx < min_x || sx >= max_x || sy < min_y {
                    let idx = sy * PLAY_W + sx;
                    bg_color[idx] = border_color;
                    bg_fg[idx] = false;
                }
            }
        }

        // 2. Render 8 MOBs and evaluate hardware collisions.
        // `mob_mask[idx]` records which interacting MOBs (`bit i`) have an opaque pixel at `(sx, sy)`.
        let mut mob_interact = [0u8; PLAY_W * PLAY_H];
        let mut final_color = bg_color;
        let mut mob_drawn = [false; PLAY_W * PLAY_H];

        // Track collisions accumulated during this frame; ORed into live `self.regs[0x18..=0x1F]`
        // (STIC collision bits are sticky until cleared by software during VBlank).
        let mut new_coll = [0u16; 8];

        // Lower-numbered MOBs have higher display priority (MOB 0 on top of MOB 7).
        for m in 0..8usize {
            let xreg = self.latched_regs[m];
            let yreg = self.latched_regs[8 + m];
            let areg = self.latched_regs[16 + m];

            let raw_x = (xreg & 0x00FF) as i32;
            if raw_x == 0 {
                // X == 0 disables the MOB completely (invisible and no collisions).
                continue;
            }
            let interact = (xreg & 0x0100) != 0;
            let visible = (xreg & 0x0200) != 0;
            if !interact && !visible {
                continue;
            }
            let x_scale: i32 = if (xreg & 0x0400) != 0 { 2 } else { 1 };

            let raw_y = (yreg & 0x007F) as i32;
            let yres = (yreg & 0x0080) != 0; // 1 = 16-row double card at half-line resolution
            let ysize2 = (yreg & 0x0100) != 0;
            let ysize4 = (yreg & 0x0200) != 0;
            let xflip = (yreg & 0x0400) != 0;
            let yflip = (yreg & 0x0800) != 0;

            // AY-3-8900 MOB vertical sizing: base row height is 1 half-line (0.5 BACKTAB card
            // rows); YSIZE2 doubles to 2 half-lines (normal 1x BACKTAB height for 8-row cards),
            // YSIZE4 quadruples to 4 half-lines, and YRES selects 16 source rows instead of 8.
            let mut y_scale_half: i32 = 1;
            if ysize2 {
                y_scale_half *= 2;
            }
            if ysize4 {
                y_scale_half *= 4;
            }
            let src_rows: i32 = if yres { 16 } else { 8 };

            let color = ((areg & 0x0007) | ((areg >> 9) & 0x0008)) as u8;
            let is_gram = (areg & 0x0800) != 0;
            let behind_bg = (areg & 0x2000) != 0;
            let base_card =
                if is_gram { ((areg >> 3) & 0x3F) as usize } else { ((areg >> 3) & 0xFF) as usize };
            let card0 = if yres { base_card & !1 } else { base_card };

            // MOB coordinate (8, 8) maps to top-left of active playfield (0, 0), shifted by
            // Delay X/Y ($0030/$0031) along with BACKTAB (as verified on River Raid's stacked
            // MOB + BACKTAB ship and bridge pylons).
            let mob_x0 = raw_x - 8 + delay_x as i32;
            let mob_y0 = (raw_y - 8) * 2 + delay_y as i32;

            for sr in 0..src_rows {
                let row_idx = if yflip { src_rows - 1 - sr } else { sr } as usize;
                let card = if row_idx < 8 {
                    card0
                } else {
                    (card0 + 1) & if is_gram { 0x3F } else { 0xFF }
                };
                let glyph_byte = if is_gram {
                    gram[card * 8 + (row_idx & 7)]
                } else {
                    grom[card * 8 + (row_idx & 7)]
                };
                if glyph_byte == 0 {
                    continue;
                }

                for sc in 0..8i32 {
                    let bit = if xflip { sc } else { 7 - sc };
                    if ((glyph_byte >> bit) & 1) == 0 {
                        continue;
                    }

                    for dy in 0..y_scale_half {
                        let py = mob_y0 + sr * y_scale_half + dy;
                        for dx in 0..x_scale {
                            let px = mob_x0 + sc * x_scale + dx;

                            // Check border vs visible playfield bounds.
                            let on_border = px < min_x as i32
                                || px >= max_x as i32
                                || py < min_y as i32
                                || py >= max_y as i32;

                            if on_border {
                                // Border collision triggers when an interacting MOB pixel hits the
                                // 1-card border area immediately around the playfield.
                                if interact
                                    && px >= (min_x as i32 - 8)
                                    && px < (PLAY_W as i32 + 8)
                                    && py >= (min_y as i32 - 16)
                                    && py < (PLAY_H as i32 + 16)
                                {
                                    new_coll[m] |= 0x0200;
                                }
                                continue;
                            }

                            let idx = (py as usize) * PLAY_W + (px as usize);

                            if interact {
                                if bg_fg[idx] {
                                    new_coll[m] |= 0x0100;
                                }
                                let prev = mob_interact[idx];
                                if prev != 0 {
                                    new_coll[m] |= u16::from(prev);
                                    for (other, slot) in new_coll.iter_mut().enumerate().take(m) {
                                        if (prev & (1 << other)) != 0 {
                                            *slot |= 1u16 << m;
                                        }
                                    }
                                }
                                mob_interact[idx] |= 1u8 << m;
                            }

                            if visible && !mob_drawn[idx] {
                                mob_drawn[idx] = true;
                                if !behind_bg || !bg_fg[idx] {
                                    final_color[idx] = color;
                                }
                            }
                        }
                    }
                }
            }
        }

        for (m, &bits) in new_coll.iter().enumerate() {
            self.regs[0x18 + m] = (self.regs[0x18 + m] | bits) & !(1u16 << m) & 0x03FF;
        }

        // 3. Blit 160x192 playfield into the 352x224 RGBA8 framebuffer (2x horizontal).
        for sy in 0..PLAY_H {
            let out_y = BORDER_Y_OUT + sy;
            let dst_row = out_y * WIDTH * 4;
            let src_row = sy * PLAY_W;
            for sx in 0..PLAY_W {
                let c = palette::rgba(final_color[src_row + sx]);
                let dst = dst_row + (BORDER_X_OUT + sx * 2) * 4;
                self.framebuffer[dst..dst + 4].copy_from_slice(&c);
                self.framebuffer[dst + 4..dst + 8].copy_from_slice(&c);
            }
        }
    }
}

/// Draws a single 8×8 card (8×16 half-lines) into the playfield buffers.
#[allow(clippy::too_many_arguments)]
fn draw_card_to_playfield(
    bg_color: &mut [u8; PLAY_W * PLAY_H],
    bg_fg: &mut [bool; PLAY_W * PLAY_H],
    base_x: usize,
    base_y: usize,
    fg: u8,
    bg: u8,
    is_gram: bool,
    card: usize,
    grom: &[u8; 2048],
    gram: &[u8; 512],
) {
    let glyph_base = card * 8;
    for row in 0..8usize {
        let bits = if is_gram { gram[glyph_base + row] } else { grom[glyph_base + row] };
        for sub in 0..2usize {
            let sy = base_y + row * 2 + sub;
            if sy >= PLAY_H {
                continue;
            }
            let row_off = sy * PLAY_W;
            for col in 0..8usize {
                let sx = base_x + col;
                if sx >= PLAY_W {
                    continue;
                }
                let is_fg = ((bits >> (7 - col)) & 1) != 0;
                bg_color[row_off + sx] = if is_fg { fg } else { bg };
                bg_fg[row_off + sx] = is_fg;
            }
        }
    }
}

/// Valid readable bitmask for STIC register `reg`.
fn reg_read_mask(reg: usize) -> u16 {
    match reg {
        0x00..=0x07 => 0x07FF,
        0x08..=0x0F => 0x0FFF,
        0x10..=0x17 => 0x3FFF,
        0x18..=0x1F => 0x03FF,
        0x28..=0x2C => 0x000F,
        0x30 | 0x31 => 0x0007,
        0x32 => 0x0003,
        _ => 0x0000,
    }
}

impl Stateful for Stic {
    fn state(&mut self, io: &mut StateIo) {
        let mut pal = self.region == Region::Pal;
        pal.state(io);
        if io.loading() {
            self.region = if pal { Region::Pal } else { Region::Ntsc };
        }
        self.regs.state(io);
        self.display_enabled.state(io);
        self.fg_bg_mode.state(io);
        self.irq_pending.state(io);
        self.latched_regs.state(io);
        self.latched_display_enabled.state(io);
        self.latched_fg_bg_mode.state(io);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grom::build_grom;

    #[test]
    fn color_stack_mode_and_mob_collisions_work() {
        let mut stic = Stic::new(Region::Ntsc);
        let grom = build_grom();
        let gram = [0u8; 512];
        let mut backtab = [0u16; 240];

        stic.start_vblank();
        stic.write(0x20, 0, true); // enable display
        let _ = stic.read(0x21, true); // Color Stack mode
        stic.write(0x28, 1, true); // CS0 = Blue
        stic.write(0x2C, 0, true); // Border = Black

        // Place solid block (GROM card 95) at row 0, col 0, white (7)
        backtab[0] = (95 << 3) | 7;
        // Place MOB 0 and MOB 1 overlapping at (8, 8) -> playfield (0, 0), visible + interacting
        for m in 0..2 {
            stic.write(m, 8 | 0x0100 | 0x0200, true);
            stic.write(8 + m, 8, true);
            stic.write(16 + m, (95 << 3) | 2, true); // Red solid block
        }

        stic.end_vblank();
        stic.render_frame(&backtab, &grom, &gram);

        // MOB 0 should collide with MOB 1 (bit 1) and background (bit 8).
        assert_eq!(stic.regs[0x18] & 0x0102, 0x0102);
        // MOB 1 should collide with MOB 0 (bit 0) and background (bit 8).
        assert_eq!(stic.regs[0x19] & 0x0101, 0x0101);
        // Top-left active pixel should be Red (MOB 0 on top of background).
        let px = (BORDER_Y_OUT * WIDTH + BORDER_X_OUT) * 4;
        assert_eq!(&stic.framebuffer()[px..px + 4], &palette::rgba(2));
    }

    #[test]
    fn mob_vertical_sizing_uses_half_line_base_for_ysize2_and_yres() {
        let mut stic = Stic::new(Region::Ntsc);
        let grom = build_grom();
        let mut gram = [0u8; 512];
        // GRAM card 40: bottom 4 rows lit (like Centipede's player ship).
        gram[40 * 8 + 4..40 * 8 + 8].fill(0xFF);
        let backtab = [0u16; 240];

        stic.start_vblank();
        stic.write(0x20, 0, true);
        let _ = stic.read(0x21, true);
        stic.write(0x28, 0, true);
        stic.write(0x2C, 0, true);

        // MOB 0: Y=8 (py=0), YRES=0, YSIZE2=0 -> 8 half-lines tall (py 0..8), Red (2).
        stic.write(0, 8 | 0x0300, true);
        stic.write(8, 8, true);
        stic.write(16, (95 << 3) | 2, true);

        // MOB 6: X=80, Y=96 (py=176), YRES=0, YSIZE2=1 -> 16 half-lines tall (py 176..192),
        // GRAM card 40 (lit rows 4..7 land at py 184..191, inside active display with no border
        // collision).
        stic.write(6, 0x0350, true);
        stic.write(8 + 6, 0x0160, true);
        stic.write(16 + 6, 0x0800 | (40 << 3) | 6, true);

        stic.end_vblank();
        stic.render_frame(&backtab, &grom, &gram);

        // MOB 0 ends at py = 7 (half-height = 8 half-lines), so py = 8 is black background.
        let p_in = ((BORDER_Y_OUT + 7) * WIDTH + BORDER_X_OUT) * 4;
        let p_out = ((BORDER_Y_OUT + 8) * WIDTH + BORDER_X_OUT) * 4;
        assert_eq!(&stic.framebuffer()[p_in..p_in + 4], &palette::rgba(2));
        assert_eq!(&stic.framebuffer()[p_out..p_out + 4], &palette::rgba(0));

        // MOB 6 is visible on row 11 (py = 184..191) and does NOT clip into the bottom border.
        let ship_x = BORDER_X_OUT + (80 - 8) * 2;
        let p_ship = ((BORDER_Y_OUT + 188) * WIDTH + ship_x) * 4;
        assert_eq!(&stic.framebuffer()[p_ship..p_ship + 4], &palette::rgba(6));
        assert_eq!(stic.regs[0x18 + 6] & 0x0200, 0, "MOB6 should not hit bottom border");
    }

    #[test]
    fn display_enable_written_while_blanked_persists_into_next_vblank_latch() {
        let mut stic = Stic::new(Region::Ntsc);
        // Frame 0 ends blanked.
        stic.start_vblank();
        stic.end_vblank();
        assert!(!stic.is_display_active());

        // Writing $0020 while blanked (outside VBlank) must survive start_vblank() and latch
        // active at Frame 1's end_vblank().
        stic.write(0x20, 0x0088, true);
        stic.start_vblank();
        stic.end_vblank();
        assert!(stic.is_display_active());

        // Without another $0020 write during Frame 2 VBlank, Frame 2 becomes blanked again.
        stic.start_vblank();
        stic.end_vblank();
        assert!(!stic.is_display_active());
    }
}
