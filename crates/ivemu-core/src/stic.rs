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

/// Packed playfield cell bits: low 4 bits = palette color (`0..=15`).
const COLOR_MASK: u8 = 0x0F;
/// Packed playfield cell bit: BACKTAB pixel is foreground (for MOB priority and collision).
const FG_BIT: u8 = 0x10;
/// Packed playfield cell bit: a higher-priority visible MOB already drew at this pixel.
const MOB_DRAWN_BIT: u8 = 0x20;

/// Pre-doubled RGBA8 pixel pairs (`[R, G, B, A, R, G, B, A]`) for each of the 16 STIC colors.
const DOUBLE_RGBA: [[u8; 8]; 16] = {
    let mut table = [[0u8; 8]; 16];
    let mut i = 0;
    while i < 16 {
        let c = palette::PALETTE_RGBA[i];
        table[i] = [c[0], c[1], c[2], c[3], c[0], c[1], c[2], c[3]];
        i += 1;
    }
    table
};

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
        let border_pair = DOUBLE_RGBA[usize::from(border_color)];

        if !self.latched_display_enabled {
            for px in self.framebuffer.as_chunks_mut::<8>().0 {
                *px = border_pair;
            }
            return;
        }

        let delay_x = (self.latched_regs[0x30] & 0x07) as usize;
        let delay_y = ((self.latched_regs[0x31] & 0x07) as usize) * 2; // in half-lines
        let ext = self.latched_regs[0x32] & 0x03;
        let mask_left = (ext & 0x01) != 0;
        let mask_top = (ext & 0x02) != 0;

        // Single packed playfield buffer (`PLAY_W * PLAY_H`):
        // bits 0..4 = current pixel color, bit 4 = BACKTAB foreground, bit 5 = visible MOB drawn.
        let mut playfield = [border_color; PLAY_W * PLAY_H];

        // 1. Render 20x12 BACKTAB cards into the scrolled playfield.
        let mut cs_idx: usize = 0;
        for row in 0..12usize {
            let base_y = row * 16 + delay_y;
            let row_base = row * 20;
            for col in 0..20usize {
                let word = backtab[row_base + col];
                let base_x = col * 8 + delay_x;

                if !self.latched_fg_bg_mode {
                    // Color Stack mode (or Colored Squares when bit 12=1 and bit 11=0).
                    let is_gram = (word & 0x0800) != 0;
                    let bit12 = (word & 0x1000) != 0;

                    if !is_gram && bit12 {
                        // Colored Squares mode: four 4x4 (4x8 half-line) quadrants.
                        let cs_color = (self.latched_regs[0x28 + cs_idx] & 0x0F) as u8;
                        let cell = |qc: u8| if qc == 7 { cs_color } else { qc | FG_BIT };
                        let q0 = cell((word & 0x0007) as u8);
                        let q1 = cell(((word >> 3) & 0x0007) as u8);
                        let q2 = cell(((word >> 6) & 0x0007) as u8);
                        let q3 = cell((((word >> 9) & 0x0003) | ((word >> 11) & 0x0004)) as u8);
                        let top_row = [q0, q0, q0, q0, q1, q1, q1, q1];
                        let bot_row = [q2, q2, q2, q2, q3, q3, q3, q3];
                        let w = 8.min(PLAY_W.saturating_sub(base_x));
                        for py in 0..8usize {
                            let sy = base_y + py;
                            if sy < PLAY_H {
                                let off = sy * PLAY_W + base_x;
                                playfield[off..off + w].copy_from_slice(&top_row[..w]);
                            }
                        }
                        for py in 8..16usize {
                            let sy = base_y + py;
                            if sy < PLAY_H {
                                let off = sy * PLAY_W + base_x;
                                playfield[off..off + w].copy_from_slice(&bot_row[..w]);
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
                            &mut playfield,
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
                        &mut playfield,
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

        // Apply border extension masking (left 8px column, right column 159, and/or top 16 half-lines).
        let min_x = if mask_left { 8 } else { 0 };
        let min_y = if mask_top { 16 } else { 0 };
        let max_x = PLAY_W - 1; // Column 159 is border on NTSC STIC (159 visible active cols)
        let max_y = PLAY_H;

        if min_y > 0 {
            playfield[..min_y * PLAY_W].fill(border_color);
        }
        for sy in min_y..PLAY_H {
            let row_off = sy * PLAY_W;
            if min_x > 0 {
                playfield[row_off..row_off + min_x].fill(border_color);
            }
            playfield[row_off + max_x] = border_color;
        }

        // 2. Render 8 MOBs and evaluate hardware collisions.
        // Only allocate the 30 KB MOB-to-MOB interaction buffer when at least two MOBs can
        // interact on this frame.
        let mut interacting_mobs = 0u8;
        let mut active_mobs = 0u8;
        for &xreg in &self.latched_regs[..8] {
            if (xreg & 0x00FF) != 0 {
                if (xreg & 0x0100) != 0 {
                    interacting_mobs += 1;
                }
                if (xreg & 0x0300) != 0 {
                    active_mobs += 1;
                }
            }
        }

        if active_mobs > 0 {
            let new_coll = if interacting_mobs >= 2 {
                let mut mob_interact = [0u8; PLAY_W * PLAY_H];
                self.render_mobs(
                    &mut playfield,
                    Some(&mut mob_interact),
                    grom,
                    gram,
                    delay_x,
                    delay_y,
                    min_x,
                    min_y,
                    max_x,
                    max_y,
                )
            } else {
                self.render_mobs(
                    &mut playfield,
                    None,
                    grom,
                    gram,
                    delay_x,
                    delay_y,
                    min_x,
                    min_y,
                    max_x,
                    max_y,
                )
            };

            for (m, &bits) in new_coll.iter().enumerate() {
                self.regs[0x18 + m] = (self.regs[0x18 + m] | bits) & !(1u16 << m) & 0x03FF;
            }
        }

        // 3. Fill top/bottom border bands and blit 160x192 playfield with left/right borders into
        // the 352x224 RGBA8 framebuffer (2x horizontal).
        let top_bytes = BORDER_Y_OUT * WIDTH * 4;
        for px in self.framebuffer[..top_bytes].as_chunks_mut::<8>().0 {
            *px = border_pair;
        }
        let bottom_start = (BORDER_Y_OUT + PLAY_H) * WIDTH * 4;
        for px in self.framebuffer[bottom_start..].as_chunks_mut::<8>().0 {
            *px = border_pair;
        }

        const LEFT_PAIRS: usize = BORDER_X_OUT / 2;
        const ROW_PAIRS: usize = WIDTH / 2;
        let active_fb = &mut self.framebuffer[top_bytes..bottom_start];
        for (dst_row, src_row) in active_fb
            .as_chunks_mut::<{ WIDTH * 4 }>()
            .0
            .iter_mut()
            .zip(playfield.as_chunks::<PLAY_W>().0)
        {
            let pairs = dst_row.as_chunks_mut::<8>().0;
            pairs[..LEFT_PAIRS].fill(border_pair);
            for (dst, &cell) in pairs[LEFT_PAIRS..LEFT_PAIRS + PLAY_W].iter_mut().zip(src_row) {
                *dst = DOUBLE_RGBA[usize::from(cell & COLOR_MASK)];
            }
            pairs[LEFT_PAIRS + PLAY_W..ROW_PAIRS].fill(border_pair);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_mobs(
        &self,
        playfield: &mut [u8; PLAY_W * PLAY_H],
        mut mob_interact: Option<&mut [u8; PLAY_W * PLAY_H]>,
        grom: &[u8; 2048],
        gram: &[u8; 512],
        delay_x: usize,
        delay_y: usize,
        min_x: usize,
        min_y: usize,
        max_x: usize,
        max_y: usize,
    ) -> [u16; 8] {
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
                            let cell = playfield[idx];

                            if interact {
                                if (cell & FG_BIT) != 0 {
                                    new_coll[m] |= 0x0100;
                                }
                                if let Some(mi) = mob_interact.as_deref_mut() {
                                    let prev = mi[idx];
                                    if prev != 0 {
                                        new_coll[m] |= u16::from(prev);
                                        for (other, slot) in new_coll.iter_mut().enumerate().take(m)
                                        {
                                            if (prev & (1 << other)) != 0 {
                                                *slot |= 1u16 << m;
                                            }
                                        }
                                    }
                                    mi[idx] = prev | (1u8 << m);
                                }
                            }

                            if visible && (cell & MOB_DRAWN_BIT) == 0 {
                                let new_color = if !behind_bg || (cell & FG_BIT) == 0 {
                                    color
                                } else {
                                    cell & COLOR_MASK
                                };
                                playfield[idx] = (cell & FG_BIT) | MOB_DRAWN_BIT | new_color;
                            }
                        }
                    }
                }
            }
        }

        new_coll
    }
}

/// Draws a single 8×8 card (8×16 half-lines) into the packed playfield buffer, decoding each
/// 8-pixel row once and duplicating it across both half-lines.
#[allow(clippy::too_many_arguments)]
#[inline]
fn draw_card_to_playfield(
    playfield: &mut [u8; PLAY_W * PLAY_H],
    base_x: usize,
    base_y: usize,
    fg: u8,
    bg: u8,
    is_gram: bool,
    card: usize,
    grom: &[u8; 2048],
    gram: &[u8; 512],
) {
    let fg_cell = fg | FG_BIT;
    let glyph_base = card * 8;
    let glyph =
        if is_gram { &gram[glyph_base..glyph_base + 8] } else { &grom[glyph_base..glyph_base + 8] };

    if base_x + 8 <= PLAY_W && base_y + 16 <= PLAY_H {
        for (row, &bits) in glyph.iter().enumerate() {
            let line = [
                if (bits & 0x80) != 0 { fg_cell } else { bg },
                if (bits & 0x40) != 0 { fg_cell } else { bg },
                if (bits & 0x20) != 0 { fg_cell } else { bg },
                if (bits & 0x10) != 0 { fg_cell } else { bg },
                if (bits & 0x08) != 0 { fg_cell } else { bg },
                if (bits & 0x04) != 0 { fg_cell } else { bg },
                if (bits & 0x02) != 0 { fg_cell } else { bg },
                if (bits & 0x01) != 0 { fg_cell } else { bg },
            ];
            let off0 = (base_y + row * 2) * PLAY_W + base_x;
            playfield[off0..off0 + 8].copy_from_slice(&line);
            playfield[off0 + PLAY_W..off0 + PLAY_W + 8].copy_from_slice(&line);
        }
    } else {
        let w = 8.min(PLAY_W.saturating_sub(base_x));
        if w == 0 {
            return;
        }
        for (row, &bits) in glyph.iter().enumerate() {
            let line = [
                if (bits & 0x80) != 0 { fg_cell } else { bg },
                if (bits & 0x40) != 0 { fg_cell } else { bg },
                if (bits & 0x20) != 0 { fg_cell } else { bg },
                if (bits & 0x10) != 0 { fg_cell } else { bg },
                if (bits & 0x08) != 0 { fg_cell } else { bg },
                if (bits & 0x04) != 0 { fg_cell } else { bg },
                if (bits & 0x02) != 0 { fg_cell } else { bg },
                if (bits & 0x01) != 0 { fg_cell } else { bg },
            ];
            let sy0 = base_y + row * 2;
            if sy0 < PLAY_H {
                let off0 = sy0 * PLAY_W + base_x;
                playfield[off0..off0 + w].copy_from_slice(&line[..w]);
            }
            let sy1 = sy0 + 1;
            if sy1 < PLAY_H {
                let off1 = sy1 * PLAY_W + base_x;
                playfield[off1..off1 + w].copy_from_slice(&line[..w]);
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

    #[test]
    fn packed_playfield_handles_scroll_borders_colored_squares_and_behind_bg_mobs() {
        let mut stic = Stic::new(Region::Ntsc);
        let grom = build_grom();
        let gram = [0xFFu8; 512];
        let mut backtab = [0u16; 240];
        // Colored Squares card at (row 1, col 1): bit 12=1, bit 11=0, q0=2(Red), q1=7(CS), q2=5(Green), q3=6(Yellow).
        backtab[21] = 0x1000 | 2 | (7 << 3) | (5 << 6) | (2 << 9) | (1 << 13);
        // Solid GRAM card 0 at (row 2, col 2) with white fg (7).
        backtab[42] = 0x0800 | 7;
        // Edge card at bottom-right (row 11, col 19) to exercise scroll clipping.
        backtab[239] = 0x0800 | 3;

        stic.start_vblank();
        stic.write(0x20, 0, true);
        let _ = stic.read(0x21, true); // Color Stack mode
        stic.write(0x28, 1, true); // CS0 = Blue
        stic.write(0x2C, 4, true); // Border = Dark Green
        stic.write(0x30, 3, true); // delay_x = 3
        stic.write(0x31, 2, true); // delay_y = 4 half-lines
        stic.write(0x32, 0x03, true); // mask_left + mask_top

        // Single interacting + visible MOB 0 behind background at (row 2, col 2) -> (16+3, 32+4).
        stic.write(0, (8 + 16) | 0x0100 | 0x0200, true);
        stic.write(8, 8 + 16, true);
        stic.write(16, 0x2000 | 0x0800 | 2, true); // behind_bg, GRAM card 0, Red

        stic.end_vblank();
        stic.render_frame(&backtab, &grom, &gram);

        // Top border and masked left/top strips must be border color (4).
        assert_eq!(&stic.framebuffer()[0..4], &palette::rgba(4));
        let masked_px = ((BORDER_Y_OUT + 4) * WIDTH + BORDER_X_OUT + 2) * 4;
        assert_eq!(&stic.framebuffer()[masked_px..masked_px + 4], &palette::rgba(4));
        // Colored squares top-left quadrant at (8+3=11, 16+4=20) -> Red (2), doubled horizontally.
        let cs_px = ((BORDER_Y_OUT + 20) * WIDTH + BORDER_X_OUT + 11 * 2) * 4;
        assert_eq!(&stic.framebuffer()[cs_px..cs_px + 4], &palette::rgba(2));
        assert_eq!(&stic.framebuffer()[cs_px + 4..cs_px + 8], &palette::rgba(2));
        // MOB 0 behind foreground GRAM card 0: collides with BG (bit 8), pixel stays White (7).
        assert_eq!(stic.regs[0x18] & 0x0100, 0x0100);
        let mob_px = ((BORDER_Y_OUT + 36) * WIDTH + BORDER_X_OUT + 19 * 2) * 4;
        assert_eq!(&stic.framebuffer()[mob_px..mob_px + 4], &palette::rgba(7));
    }
}
