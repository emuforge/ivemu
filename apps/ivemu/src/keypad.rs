//! On-screen 3x4 Intellivision keypad overlay controlled with a standard gamepad.
//!
//! Holding the `keypad` trigger (`L2` / `LT`) brings up a compact semi-transparent 3x4 keypad
//! (`1 2 3 / 4 5 6 / 7 8 9 / C 0 E`) in the corner of the screen. While held, D-pad or left-stick
//! directions move the highlighted key (without leaking into the game's disc) and `South` (`A` /
//! `Cross`) presses and holds the highlighted key on the Intellivision hand controller.

use forge_app::standalone::Input;

/// Initial delay (in frames at 60 Hz) before a held direction begins repeating.
const REPEAT_DELAY: u8 = 18;
/// Interval (in frames at 60 Hz) between repeated cursor moves while a direction is held.
const REPEAT_INTERVAL: u8 = 10;
/// Analog stick deflection threshold for moving the keypad cursor.
const STICK_THRESHOLD: i16 = 16_384;

/// 3x4 Intellivision keypad layout, matching `Controller::keypad` bits `0..=11`:
/// `0..=8` -> `1..=9`, `9` -> Clear (`C`), `10` -> `0`, `11` -> Enter (`E`).
const LABELS: [char; 12] = ['1', '2', '3', '4', '5', '6', '7', '8', '9', 'C', '0', 'E'];

/// Per-player on-screen keypad state.
#[derive(Clone, Debug, Default)]
pub struct KeypadOverlay {
    active: bool,
    row: u8,
    col: u8,
    pressed: bool,
    prev_dir: (i8, i8),
    hold_frames: u8,
}

impl KeypadOverlay {
    /// Returns whether the keypad overlay is currently visible (trigger held).
    #[cfg(test)]
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// Returns the currently selected `(row, col)` cell (`0..4`, `0..3`).
    #[cfg(test)]
    #[must_use]
    pub fn cursor(&self) -> (u8, u8) {
        (self.row, self.col)
    }

    /// Returns the `Controller::keypad` bit index (`0..=11`) of the currently selected key.
    #[must_use]
    pub fn selected_bit(&self) -> u8 {
        self.row * 3 + self.col
    }

    /// Updates the keypad overlay from one frame of gamepad/keyboard [`Input`] and returns
    /// `(active, keypad_mask)`.
    ///
    /// `trigger_bit` is the bit index in `input.buttons` for the `keypad` (`l2`) button.
    /// `confirm_bit` is the bit index for `action_top` (`south`).
    pub fn update(&mut self, input: &Input, trigger_bit: u32, confirm_bit: u32) -> (bool, u16) {
        let b = input.buttons;
        let held = (b & (1 << trigger_bit)) != 0;
        if !held {
            self.active = false;
            self.pressed = false;
            self.prev_dir = (0, 0);
            self.hold_frames = 0;
            return (false, 0);
        }

        let dir = Self::read_direction(input);
        if !self.active {
            // Opening the overlay: ignore any already-held direction until it changes or repeats.
            self.active = true;
            self.prev_dir = dir;
            self.hold_frames = 0;
        } else if dir == (0, 0) {
            self.prev_dir = (0, 0);
            self.hold_frames = 0;
        } else if dir != self.prev_dir {
            self.step_cursor(dir);
            self.prev_dir = dir;
            self.hold_frames = 0;
        } else {
            self.hold_frames = self.hold_frames.saturating_add(1);
            if self.hold_frames >= REPEAT_DELAY
                && (self.hold_frames - REPEAT_DELAY).is_multiple_of(REPEAT_INTERVAL)
            {
                self.step_cursor(dir);
            }
        }

        self.pressed = (b & (1 << confirm_bit)) != 0;
        let mut mask = 0u16;
        if self.pressed {
            mask |= 1u16 << self.selected_bit();
        }
        // Start (Enter, bit 7) and Select (Clear, bit 8) remain directly usable while open.
        if (b & (1 << 7)) != 0 {
            mask |= 1u16 << 11;
        }
        if (b & (1 << 8)) != 0 {
            mask |= 1u16 << 9;
        }
        (true, mask)
    }

    fn read_direction(input: &Input) -> (i8, i8) {
        let b = input.buttons;
        let mut dx: i8 = 0;
        let mut dy: i8 = 0;
        if (b & (1 << 2)) != 0 || input.axes[0] <= -STICK_THRESHOLD {
            dx -= 1;
        }
        if (b & (1 << 3)) != 0 || input.axes[0] >= STICK_THRESHOLD {
            dx += 1;
        }
        // axes[1] is +up / -down in forge-app.
        if (b & (1 << 0)) != 0 || input.axes[1] >= STICK_THRESHOLD {
            dy -= 1;
        }
        if (b & (1 << 1)) != 0 || input.axes[1] <= -STICK_THRESHOLD {
            dy += 1;
        }
        (dx, dy)
    }

    fn step_cursor(&mut self, (dx, dy): (i8, i8)) {
        if dx < 0 {
            self.col = if self.col == 0 { 2 } else { self.col - 1 };
        } else if dx > 0 {
            self.col = (self.col + 1) % 3;
        }
        if dy < 0 {
            self.row = if self.row == 0 { 3 } else { self.row - 1 };
        } else if dy > 0 {
            self.row = (self.row + 1) % 4;
        }
    }

    /// Alpha-blends the 3x4 keypad onto an RGBA8 framebuffer (`width x height`).
    ///
    /// `align_right` places the keypad in the bottom-right corner (Player 1) when `true`, or
    /// bottom-left corner (Player 2) when `false`.
    pub fn draw(&self, rgba: &mut [u8], width: usize, height: usize, align_right: bool) {
        if !self.active || width < 96 || height < 120 {
            return;
        }

        const CELL_W: usize = 22;
        const CELL_H: usize = 20;
        const GAP: usize = 3;
        const PAD: usize = 5;
        const HEADER_H: usize = 12;

        let panel_w = PAD * 2 + CELL_W * 3 + GAP * 2; // 82 px
        let panel_h = PAD * 2 + HEADER_H + CELL_H * 4 + GAP * 3; // 111 px
        let margin = 8;
        let x0 = if align_right { width.saturating_sub(panel_w + margin) } else { margin };
        let y0 = height.saturating_sub(panel_h + margin);

        let mut frame = Frame { rgba, w: width, h: height };
        let panel = Rect { x: x0, y: y0, w: panel_w, h: panel_h };

        // Semi-transparent dark Intellivision bezel with warm gold border.
        frame.fill_rect(panel, [14, 16, 22, 215]);
        frame.stroke_rect(panel, [212, 164, 56, 240]);

        // Compact title label across the top bar.
        let title = if align_right { "P1 KEY" } else { "P2 KEY" };
        let title_w = title.len() * 6 - 1;
        let tx = x0 + (panel_w.saturating_sub(title_w)) / 2;
        let ty = y0 + 4;
        for (i, ch) in title.chars().enumerate() {
            frame.draw_glyph_5x7(tx + i * 6, ty, ch, [224, 184, 88, 255]);
        }

        // Draw the 3x4 key grid.
        let grid_y = y0 + PAD + HEADER_H;
        for r in 0..4usize {
            for c in 0..3usize {
                let idx = r * 3 + c;
                let selected = r as u8 == self.row && c as u8 == self.col;
                let cell = Rect {
                    x: x0 + PAD + c * (CELL_W + GAP),
                    y: grid_y + r * (CELL_H + GAP),
                    w: CELL_W,
                    h: CELL_H,
                };

                let (fill, border, fg) = if selected && self.pressed {
                    ([245, 194, 66, 250], [255, 245, 200, 255], [20, 18, 16, 255])
                } else if selected {
                    ([68, 56, 26, 240], [248, 204, 84, 255], [255, 244, 204, 255])
                } else {
                    ([32, 36, 46, 225], [96, 104, 122, 235], [230, 234, 242, 255])
                };

                frame.fill_rect(cell, fill);
                frame.stroke_rect(cell, border);
                if selected {
                    frame.stroke_rect(
                        Rect {
                            x: cell.x + 1,
                            y: cell.y + 1,
                            w: cell.w.saturating_sub(2),
                            h: cell.h.saturating_sub(2),
                        },
                        border,
                    );
                }

                let gx = cell.x + (CELL_W - 10) / 2;
                let gy = cell.y + (CELL_H - 14) / 2;
                frame.draw_glyph_5x7_2x(gx, gy, LABELS[idx], fg);
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Rect {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}

struct Frame<'a> {
    rgba: &'a mut [u8],
    w: usize,
    h: usize,
}

impl Frame<'_> {
    fn blend_pixel(&mut self, x: usize, y: usize, color: [u8; 4]) {
        if x >= self.w || y >= self.h {
            return;
        }
        let off = (y * self.w + x) * 4;
        if off + 3 >= self.rgba.len() {
            return;
        }
        let a = u16::from(color[3]);
        let inv = 255 - a;
        for ch in 0..3 {
            let dst = u16::from(self.rgba[off + ch]);
            let src = u16::from(color[ch]);
            self.rgba[off + ch] = ((src * a + dst * inv + 127) / 255) as u8;
        }
        self.rgba[off + 3] = 255;
    }

    fn fill_rect(&mut self, r: Rect, color: [u8; 4]) {
        let x_end = (r.x + r.w).min(self.w);
        let y_end = (r.y + r.h).min(self.h);
        for py in r.y..y_end {
            for px in r.x..x_end {
                self.blend_pixel(px, py, color);
            }
        }
    }

    fn stroke_rect(&mut self, r: Rect, color: [u8; 4]) {
        if r.w == 0 || r.h == 0 {
            return;
        }
        for px in r.x..(r.x + r.w) {
            self.blend_pixel(px, r.y, color);
            self.blend_pixel(px, r.y + r.h - 1, color);
        }
        for py in r.y..(r.y + r.h) {
            self.blend_pixel(r.x, py, color);
            self.blend_pixel(r.x + r.w - 1, py, color);
        }
    }

    fn draw_glyph_5x7(&mut self, x: usize, y: usize, ch: char, color: [u8; 4]) {
        let rows = glyph_5x7(ch);
        for (ry, &bits) in rows.iter().enumerate() {
            for rx in 0..5usize {
                if ((bits >> (4 - rx)) & 1) != 0 {
                    self.blend_pixel(x + rx, y + ry, color);
                }
            }
        }
    }

    fn draw_glyph_5x7_2x(&mut self, x: usize, y: usize, ch: char, color: [u8; 4]) {
        let rows = glyph_5x7(ch);
        for (ry, &bits) in rows.iter().enumerate() {
            for rx in 0..5usize {
                if ((bits >> (4 - rx)) & 1) != 0 {
                    let px = x + rx * 2;
                    let py = y + ry * 2;
                    self.blend_pixel(px, py, color);
                    self.blend_pixel(px + 1, py, color);
                    self.blend_pixel(px, py + 1, color);
                    self.blend_pixel(px + 1, py + 1, color);
                }
            }
        }
    }
}

fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch {
        '0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        '2' => [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111],
        '3' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
        '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        '5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        '6' => [0b01110, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b01110],
        '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        '9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00001, 0b01110],
        'C' => [0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110],
        'E' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111],
        'K' => [0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001],
        'P' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000],
        'Y' => [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100],
        _ => [0; 7],
    }
}
