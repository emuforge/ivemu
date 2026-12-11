//! ivemu's standalone mode. The app shell is forge's: this defines the Intellivision's controls,
//! settings, file formats, and joins `ivemu-core` to `forge-app`.
//!
//! Exposed as a library so Android, libretro, WebAssembly, and multi-core front ends all reuse
//! the exact same [`CORE`] and [`EMULATOR`].
#![deny(unsafe_code)]

use forge_app::screen::Screen;
#[cfg(feature = "palettes")]
use forge_app::standalone::Files;
use forge_app::standalone::{
    Axis, Button, Console, Core, Emulator, Input, Opens, PLAYERS, Setting, Start, Values,
};
#[cfg(feature = "overscan")]
use forge_extra_overscan::{OverscanPreset, STANDARD_CHOICES, crop_rgba};
use forge_keypad::{INTV_3X4, KeypadConfig, KeypadOverlay, OPACITY_CHOICES, Opacity};
#[cfg(feature = "palettes")]
use ivemu_core::palette::PALETTE_RGBA;
use ivemu_core::{
    AUDIO_RATE, Cartridge, Console as Intv, Controller, Disc, HEIGHT, Input as Held, Region,
    Settings, WIDTH,
};

const fn button(name: &'static str, pad: &'static str) -> Button {
    Button { name, pad }
}

const fn setting(
    name: &'static str,
    label: &'static str,
    values: Values,
    default: i32,
    at_reset: bool,
) -> Setting {
    Setting {
        name,
        label,
        values,
        default,
        at_reset,
        on_controls: false,
        excludes: "",
        per_game: false,
    }
}

/// Intellivision hand controller buttons mapped to the standard emuforge gamepad layout.
/// Holding `keypad` (`l2` / Left Trigger) opens the on-screen 3x4 keypad overlay.
static BUTTONS: [Button; 13] = [
    button("up", "up"),
    button("down", "down"),
    button("left", "left"),
    button("right", "right"),
    button("action_top", "south"),
    button("action_left", "west"),
    button("action_right", "east"),
    button("enter", "start"),
    button("clear", "select"),
    button("key_1", "north"),
    button("key_2", "l1"),
    button("key_3", "r1"),
    button("keypad", "l2"),
];

/// Analog left stick axes for full 16-direction Intellivision disc input (and keypad navigation).
static AXES: [Axis; 2] = [
    Axis { names: ["disc_left", "disc_right"], pad: "left_x", keys: 32767 },
    Axis { names: ["disc_down", "disc_up"], pad: "left_y", keys: 32767 },
];

/// Bit index of `keypad` (`l2`) in [`BUTTONS`].
const KEYPAD_TRIGGER_BIT: u32 = 12;
/// Bit index of `action_top` (`south`) in [`BUTTONS`], used to press the highlighted keypad key.
const KEYPAD_CONFIRM_BIT: u32 = 4;

/// Host keyboard keys mapped directly to Player 1's 12-key Intellivision keypad.
/// Bit index corresponds to `Controller::keypad`: 0..=8 -> Keys 1..=9, 9 -> Clear, 10 -> 0, 11 -> Enter.
const KEYS: [(&str, u8); 24] = [
    ("Digit1", 0),
    ("Digit2", 1),
    ("Digit3", 2),
    ("Digit4", 3),
    ("Digit5", 4),
    ("Digit6", 5),
    ("Digit7", 6),
    ("Digit8", 7),
    ("Digit9", 8),
    ("Backspace", 9),
    ("Delete", 9),
    ("Digit0", 10),
    ("Enter", 11),
    ("Numpad1", 0),
    ("Numpad2", 1),
    ("Numpad3", 2),
    ("Numpad4", 3),
    ("Numpad5", 4),
    ("Numpad6", 5),
    ("Numpad7", 6),
    ("Numpad8", 7),
    ("Numpad9", 8),
    ("Numpad0", 10),
    ("NumpadEnter", 11),
];

/// Host key names passed to `forge-app`.
static HOST_KEYS: [&str; KEYS.len()] = {
    let mut names = [""; KEYS.len()];
    let mut i = 0;
    while i < names.len() {
        names[i] = KEYS[i].0;
        i += 1;
    }
    names
};

static SETTINGS: &[Setting] = &[
    setting("region", "Region", Values::Choice(&["Auto", "NTSC (60 Hz)", "PAL (50 Hz)"]), 0, true),
    setting("swap_controllers", "Swap Controllers (P1 <-> P2)", Values::Toggle, 0, false),
    setting("keypad_opacity", "Keypad Opacity", Values::Choice(&OPACITY_CHOICES), 1, false),
    #[cfg(feature = "palettes")]
    setting(
        "palette",
        "Color Palette",
        Values::Files(Files::new(&["Standard NTSC", "Vibrant", "Muted"], "palettes")),
        0,
        false,
    ),
    #[cfg(feature = "overscan")]
    setting("overscan", "Overscan Crop", Values::Choice(STANDARD_CHOICES), 0, false),
    #[cfg(feature = "audio_filter")]
    setting("audio_lowpass", "Audio Low-Pass Filter", Values::Toggle, 0, false),
    setting("intellivoice", "Intellivoice", Values::Choice(&["On", "Off"]), 0, true),
];

/// Looks up the initial value of a named setting from `Start`, falling back to its default.
fn setting_value(start: &Start, name: &str) -> i32 {
    SETTINGS
        .iter()
        .position(|s| s.name == name)
        .and_then(|idx| start.settings().get(idx).copied())
        .unwrap_or_else(|| SETTINGS.iter().find(|s| s.name == name).map_or(0, |s| s.default))
}

/// Every color in `ivemu_core::palette::PALETTE_RGBA` has a distinct green byte, allowing O(1)
/// palette remapping from the core's RGBA framebuffer without modifying the core.
#[cfg(feature = "palettes")]
const GREEN_TO_IDX: [u8; 256] = {
    let mut lut = [0u8; 256];
    let mut i = 0usize;
    while i < 16 {
        lut[PALETTE_RGBA[i][1] as usize] = i as u8;
        i += 1;
    }
    lut
};

#[cfg(feature = "palettes")]
const VIBRANT_PALETTE: [[u8; 4]; 16] = [
    [0x00, 0x00, 0x00, 0xFF], // 0: Black
    [0x00, 0x34, 0xFF, 0xFF], // 1: Blue
    [0xFF, 0x2A, 0x00, 0xFF], // 2: Red
    [0xDB, 0xE2, 0x58, 0xFF], // 3: Tan
    [0x00, 0x86, 0x0A, 0xFF], // 4: Dark Green
    [0x00, 0xBF, 0x1E, 0xFF], // 5: Green
    [0xFF, 0xF0, 0x18, 0xFF], // 6: Yellow
    [0xFF, 0xFF, 0xFF, 0xFF], // 7: White
    [0xAA, 0xAC, 0xAC, 0xFF], // 8: Grey
    [0x44, 0xD8, 0xFF, 0xFF], // 9: Cyan
    [0xFF, 0xA2, 0x00, 0xFF], // 10: Orange
    [0x48, 0x64, 0x00, 0xFF], // 11: Brown
    [0xFF, 0x24, 0x7A, 0xFF], // 12: Pink
    [0xB8, 0x8A, 0xFF, 0xFF], // 13: Light Blue
    [0x66, 0xE0, 0x20, 0xFF], // 14: Yellow-Green
    [0xDC, 0x14, 0x88, 0xFF], // 15: Purple
];

#[cfg(feature = "palettes")]
const MUTED_PALETTE: [[u8; 4]; 16] = [
    [0x08, 0x08, 0x0A, 0xFF], // 0: Black
    [0x1E, 0x3E, 0xD4, 0xFF], // 1: Blue
    [0xD8, 0x4A, 0x28, 0xFF], // 2: Red
    [0xBA, 0xC2, 0x6E, 0xFF], // 3: Tan
    [0x18, 0x6C, 0x22, 0xFF], // 4: Dark Green
    [0x24, 0x94, 0x36, 0xFF], // 5: Green
    [0xDF, 0xD2, 0x44, 0xFF], // 6: Yellow
    [0xEB, 0xEB, 0xE6, 0xFF], // 7: White
    [0x9A, 0x9B, 0x9B, 0xFF], // 8: Grey
    [0x62, 0xB8, 0xDC, 0xFF], // 9: Cyan
    [0xDC, 0x98, 0x24, 0xFF], // 10: Orange
    [0x46, 0x58, 0x18, 0xFF], // 11: Brown
    [0xDC, 0x48, 0x7C, 0xFF], // 12: Pink
    [0xAE, 0x92, 0xDC, 0xFF], // 13: Light Blue
    [0x72, 0xB8, 0x46, 0xFF], // 14: Yellow-Green
    [0xB0, 0x30, 0x78, 0xFF], // 15: Purple
];

/// Parses a 16-color `.pal` file (48-byte RGB, 64-byte RGBA, or text hex/decimal RGB lines).
#[cfg(feature = "palettes")]
fn parse_pal_bytes(data: &[u8]) -> Option<[[u8; 4]; 16]> {
    if data.len() == 48 {
        let mut out = [[0u8; 4]; 16];
        for (dst, chunk) in out.iter_mut().zip(data.as_chunks::<3>().0) {
            *dst = [chunk[0], chunk[1], chunk[2], 0xFF];
        }
        return Some(out);
    }
    if data.len() == 64 {
        let mut out = [[0u8; 4]; 16];
        for (dst, chunk) in out.iter_mut().zip(data.as_chunks::<4>().0) {
            *dst = [chunk[0], chunk[1], chunk[2], 0xFF];
        }
        return Some(out);
    }
    let text = std::str::from_utf8(data).ok()?;
    let mut out = [[0u8; 4]; 16];
    let mut count = 0usize;
    for raw_line in text.lines() {
        let trimmed = raw_line.split(';').next().unwrap_or_default().trim();
        let candidate = if let Some(after_hash) = trimmed.strip_prefix('#') {
            if after_hash.len() >= 6 && after_hash.as_bytes()[..6].iter().all(u8::is_ascii_hexdigit)
            {
                &after_hash[..6]
            } else {
                ""
            }
        } else {
            trimmed.split('#').next().unwrap_or_default().trim()
        };
        if candidate.is_empty() {
            continue;
        }
        let hex = candidate
            .strip_prefix("0x")
            .or_else(|| candidate.strip_prefix("0X"))
            .unwrap_or(candidate);
        let parsed = if hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            Some([r, g, b, 0xFF])
        } else {
            let nums: Vec<u8> = candidate
                .split(|c: char| c.is_ascii_whitespace() || c == ',')
                .filter(|t| !t.is_empty())
                .filter_map(|t| t.parse::<u8>().ok())
                .collect();
            if nums.len() >= 3 { Some([nums[0], nums[1], nums[2], 0xFF]) } else { None }
        };
        if let Some(rgba) = parsed {
            out[count] = rgba;
            count += 1;
            if count == 16 {
                return Some(out);
            }
        }
    }
    None
}

#[cfg(feature = "palettes")]
fn resolve_palette(value: i32, files: Option<Files>) -> Option<[[u8; 4]; 16]> {
    match value {
        0 => None,
        1 => Some(VIBRANT_PALETTE),
        2 => Some(MUTED_PALETTE),
        other => {
            let path = files?.path(other)?;
            let bytes = std::fs::read(&path).ok()?;
            parse_pal_bytes(&bytes)
        }
    }
}

/// What `forge-app` runs.
pub static EMULATOR: Emulator = Emulator {
    name: "ivemu",
    version: env!("CARGO_PKG_VERSION"),
    commit: option_env!("EMUFORGE_BUILD_COMMIT"),
    files: &["int", "bin", "rom", "zip"],
    buttons: &BUTTONS,
    own_screen: false,
    settings: SETTINGS,
    help: "\
Disc: D-pad, left stick, or arrow keys
Action buttons: south (top), west (bottom-left), east (bottom-right)
On-screen keypad: hold L2 (left trigger), move with D-pad/left stick, press south (A/Cross)
Quick keys: number keys 0-9, Backspace (Clear), Enter (Enter), or Start (Enter) / Select (Clear) / North (1)",
    load: |game, start| Ok(Box::new(Game::load(game, start)?)),
};

/// Best-effort TV standard from parenthesized/bracketed region tags in the filename.
fn region_from_name(name: &str) -> Option<Region> {
    let mut saw_ntsc = false;
    let mut saw_pal = false;
    let mut rest = name;
    while let Some(open_at) = rest.find(['(', '[']) {
        let close = if rest.as_bytes()[open_at] == b'(' { ')' } else { ']' };
        let after = &rest[open_at + 1..];
        let Some(close_at) = after.find(close) else {
            break;
        };
        for raw in after[..close_at].split([',', ';', '+', '/']) {
            match raw.trim().to_ascii_lowercase().as_str() {
                "usa" | "us" | "u" | "ue" | "canada" | "ca" | "japan" | "jp" | "ntsc" | "world"
                | "w" => saw_ntsc = true,
                "europe" | "eur" | "eu" | "e" | "france" | "germany" | "uk" | "pal"
                | "australia" => saw_pal = true,
                _ => {}
            }
        }
        rest = &after[close_at + 1..];
    }
    if saw_ntsc {
        Some(Region::Ntsc)
    } else if saw_pal {
        Some(Region::Pal)
    } else {
        None
    }
}

fn new_keypad_overlay() -> KeypadOverlay {
    KeypadOverlay::new(KeypadConfig::with_buttons(KEYPAD_TRIGGER_BIT, KEYPAD_CONFIRM_BIT))
}

struct Game {
    console: Intv,
    /// Player 1 keypad bitmask from the host keyboard.
    host_keypad: u16,
    /// Live controller port swap (`false` = P1 left / P2 right, `true` = P1 right / P2 left).
    swap_controllers: bool,
    /// Per-player on-screen gamepad keypad overlays (Player 1 = index 0, Player 2 = index 1).
    keypad_ui: [KeypadOverlay; 2],
    /// Visual opacity of the on-screen keypad overlay.
    keypad_opacity: Opacity,
    /// Raw cartridge bytes (used for savestate identity).
    data: Vec<u8>,
    /// Lazy RGBA scratch buffer, allocated only when a custom palette, overscan, or keypad is active.
    frame_rgba: Vec<u8>,
    #[cfg(feature = "palettes")]
    palette_files: Option<Files>,
    #[cfg(feature = "palettes")]
    custom_palette: Option<[[u8; 4]; 16]>,
    #[cfg(feature = "overscan")]
    overscan: OverscanPreset,
    #[cfg(feature = "overscan")]
    crop_rgba: Vec<u8>,
    #[cfg(feature = "audio_filter")]
    audio_lowpass: bool,
    #[cfg(feature = "audio_filter")]
    lp_state: [i32; 2],
    #[cfg(feature = "audio_filter")]
    filtered_audio: Vec<i16>,
}

impl Game {
    fn load(game: &[u8], start: &Start) -> Result<Self, String> {
        let cartridge = Cartridge::load(game).map_err(|e| e.to_string())?;
        let region = match setting_value(start, "region") {
            1 => Region::Ntsc,
            2 => Region::Pal,
            _ => start.game_name().and_then(region_from_name).unwrap_or(Region::Ntsc),
        };
        let intellivoice = setting_value(start, "intellivoice") == 0;
        let settings = Settings { region, ram_fill: 0, intellivoice };
        let console = Intv::from_cartridge(cartridge, &settings);

        #[cfg(feature = "palettes")]
        let (palette_files, custom_palette) = {
            let files =
                SETTINGS.iter().position(|s| s.name == "palette").and_then(|idx| start.files(idx));
            let val = setting_value(start, "palette");
            (files, resolve_palette(val, files))
        };

        Ok(Self {
            console,
            host_keypad: 0,
            swap_controllers: setting_value(start, "swap_controllers") != 0,
            keypad_ui: [new_keypad_overlay(), new_keypad_overlay()],
            keypad_opacity: Opacity::from_index(setting_value(start, "keypad_opacity") as usize),
            data: game.to_vec(),
            frame_rgba: Vec::new(),
            #[cfg(feature = "palettes")]
            palette_files,
            #[cfg(feature = "palettes")]
            custom_palette,
            #[cfg(feature = "overscan")]
            overscan: OverscanPreset::from_standard_index(setting_value(start, "overscan") as usize),
            #[cfg(feature = "overscan")]
            crop_rgba: Vec::new(),
            #[cfg(feature = "audio_filter")]
            audio_lowpass: setting_value(start, "audio_lowpass") != 0,
            #[cfg(feature = "audio_filter")]
            lp_state: [0; 2],
            #[cfg(feature = "audio_filter")]
            filtered_audio: Vec::new(),
        })
    }

    fn has_post_processing(&self) -> bool {
        if self.keypad_ui[0].is_active() || self.keypad_ui[1].is_active() {
            return true;
        }
        #[cfg(feature = "palettes")]
        if self.custom_palette.is_some() {
            return true;
        }
        #[cfg(feature = "overscan")]
        if !self.overscan.is_off() {
            return true;
        }
        false
    }

    fn controller_from(
        input: &Input,
        extra_keypad: u16,
        overlay: &mut KeypadOverlay,
    ) -> Controller {
        let (overlay_open, mut overlay_keypad) =
            overlay.update_bitmask(input.buttons, input.axes[0], input.axes[1], &INTV_3X4);
        if overlay_open {
            // Start (Enter, bit 7) and Select (Clear, bit 8) remain directly usable while open.
            if (input.buttons & (1 << 7)) != 0 {
                overlay_keypad |= 1u16 << 11;
            }
            if (input.buttons & (1 << 8)) != 0 {
                overlay_keypad |= 1u16 << 9;
            }
            // While the keypad overlay is open, capture D-pad/stick/face buttons for keypad
            // selection so the player does not accidentally steer or fire in the game.
            return Controller {
                disc: Disc::Neutral,
                action_top: false,
                action_left: false,
                action_right: false,
                keypad: extra_keypad | overlay_keypad,
            };
        }

        let b = input.buttons;
        let up = (b & (1 << 0)) != 0;
        let down = (b & (1 << 1)) != 0;
        let left = (b & (1 << 2)) != 0;
        let right = (b & (1 << 3)) != 0;

        // Prefer analog left stick for full 16-direction disc when deflected, else 8-way D-pad.
        // forge-app axes have +X = right, +Y = up; Disc::from_analog uses +Y = down (South).
        let sx = f32::from(input.axes[0]) / 32767.0;
        let sy = -f32::from(input.axes[1]) / 32767.0;
        let analog_disc = Disc::from_analog(sx, sy);
        let disc = if analog_disc != Disc::Neutral {
            analog_disc
        } else {
            Disc::from_dpad(up, down, left, right)
        };

        let mut keypad = extra_keypad;
        if (b & (1 << 7)) != 0 {
            keypad |= 1 << 11; // Enter
        }
        if (b & (1 << 8)) != 0 {
            keypad |= 1 << 9; // Clear
        }
        if (b & (1 << 9)) != 0 {
            keypad |= 1 << 0; // Key 1
        }
        if (b & (1 << 10)) != 0 {
            keypad |= 1 << 1; // Key 2
        }
        if (b & (1 << 11)) != 0 {
            keypad |= 1 << 2; // Key 3
        }

        Controller {
            disc,
            action_top: (b & (1 << 4)) != 0,
            action_left: (b & (1 << 5)) != 0,
            action_right: (b & (1 << 6)) != 0,
            keypad,
        }
    }
}

impl Console for Game {
    fn data(&self) -> Vec<u8> {
        self.data.clone()
    }

    fn about(&self) -> (&'static str, String) {
        let region = match self.console.settings().region {
            Region::Ntsc => "NTSC",
            Region::Pal => "PAL",
        };
        ("System", format!("{region}, {}", self.console.cartridge().layout_name()))
    }

    fn keys(&self) -> &'static [&'static str] {
        &HOST_KEYS
    }

    fn axes(&self) -> &'static [Axis] {
        &AXES
    }

    fn set_keys(&mut self, held: u128) {
        let mut mask = 0u16;
        for (i, &(_, bit)) in KEYS.iter().enumerate() {
            if ((held >> i) & 1) != 0 {
                mask |= 1u16 << bit;
            }
        }
        self.host_keypad = mask;
    }

    fn step(&mut self, input: &[Input; PLAYERS]) -> Result<(), String> {
        let p1 = Self::controller_from(&input[0], self.host_keypad, &mut self.keypad_ui[0]);
        let p2 = Self::controller_from(&input[1], 0, &mut self.keypad_ui[1]);
        let held = if self.swap_controllers {
            Held { left: p2, right: p1 }
        } else {
            Held { left: p1, right: p2 }
        };
        self.console.run_frame(held);

        #[cfg(feature = "audio_filter")]
        if self.audio_lowpass {
            // 1-pole fixed-point RC low-pass filter (~4.5 kHz at 48 kHz; zero work when Off).
            const ALPHA: i32 = 110; // out of 256
            let raw = self.console.audio_samples();
            self.filtered_audio.clear();
            self.filtered_audio.reserve(raw.len());
            for pair in raw.as_chunks::<2>().0 {
                for (ch, &sample) in pair.iter().enumerate() {
                    let x = i32::from(sample);
                    let y = self.lp_state[ch] + (((x - self.lp_state[ch]) * ALPHA) >> 8);
                    self.lp_state[ch] = y;
                    self.filtered_audio
                        .push(y.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16);
                }
            }
        }
        Ok(())
    }

    fn reset(&mut self) -> bool {
        self.console.reset();
        for ui in &mut self.keypad_ui {
            ui.reset();
        }
        #[cfg(feature = "audio_filter")]
        {
            self.lp_state = [0; 2];
        }
        true
    }

    fn present(&mut self, screen: &mut Screen<'_>) -> Result<(), String> {
        let fb = self.console.framebuffer();
        if !self.has_post_processing() {
            // Strict zero-cost fast path: copy directly into screen memory with zero allocations.
            let into = screen.pixels(WIDTH as u32, HEIGHT as u32);
            into.copy_from_slice(fb);
            return Ok(());
        }

        let needed = WIDTH * HEIGHT * 4;
        if self.frame_rgba.len() != needed {
            self.frame_rgba.resize(needed, 0);
        }

        #[cfg(feature = "palettes")]
        if let Some(pal) = self.custom_palette {
            for (src, dst) in
                fb.as_chunks::<4>().0.iter().zip(self.frame_rgba.as_chunks_mut::<4>().0)
            {
                let idx = usize::from(GREEN_TO_IDX[usize::from(src[1])]);
                *dst = pal[idx];
            }
        } else {
            self.frame_rgba.copy_from_slice(fb);
        }
        #[cfg(not(feature = "palettes"))]
        self.frame_rgba.copy_from_slice(fb);

        #[cfg(feature = "overscan")]
        let (out_w, out_h, use_crop) = {
            let crop = self.overscan.crop_for_dimensions(WIDTH, HEIGHT);
            if crop.is_empty() {
                (WIDTH, HEIGHT, false)
            } else {
                let (cw, ch) =
                    crop_rgba(&self.frame_rgba, WIDTH, HEIGHT, crop, &mut self.crop_rgba);
                (cw, ch, true)
            }
        };
        #[cfg(not(feature = "overscan"))]
        let (out_w, out_h, use_crop) = (WIDTH, HEIGHT, false);

        #[cfg(feature = "overscan")]
        let target_buf: &mut [u8] =
            if use_crop { &mut self.crop_rgba } else { &mut self.frame_rgba };
        #[cfg(not(feature = "overscan"))]
        let target_buf: &mut [u8] = {
            let _ = use_crop;
            &mut self.frame_rgba
        };

        self.keypad_ui[0].draw_rgba(target_buf, out_w, out_h, &INTV_3X4, true, self.keypad_opacity);
        self.keypad_ui[1].draw_rgba(
            target_buf,
            out_w,
            out_h,
            &INTV_3X4,
            false,
            self.keypad_opacity,
        );

        let into = screen.pixels(out_w as u32, out_h as u32);
        into.copy_from_slice(target_buf);
        Ok(())
    }

    fn square(&self) -> f64 {
        4.0 / 3.0
    }

    fn sound(&self) -> &[i16] {
        #[cfg(feature = "audio_filter")]
        if self.audio_lowpass {
            return &self.filtered_audio;
        }
        self.console.audio_samples()
    }

    fn sound_rate(&self) -> f64 {
        f64::from(AUDIO_RATE)
    }

    fn frame_rate(&self) -> f64 {
        self.console.frame_rate()
    }

    fn set(&mut self, setting: usize, value: i32) {
        let Some(def) = SETTINGS.get(setting) else {
            return;
        };
        match def.name {
            "swap_controllers" => self.swap_controllers = value != 0,
            "keypad_opacity" => self.keypad_opacity = Opacity::from_index(value as usize),
            #[cfg(feature = "palettes")]
            "palette" => {
                self.custom_palette = resolve_palette(value, self.palette_files);
            }
            #[cfg(feature = "overscan")]
            "overscan" => {
                self.overscan = OverscanPreset::from_standard_index(value as usize);
            }
            #[cfg(feature = "audio_filter")]
            "audio_lowpass" => {
                self.audio_lowpass = value != 0;
                if !self.audio_lowpass {
                    self.lp_state = [0; 2];
                }
            }
            _ => {}
        }
    }

    fn save_state(&mut self) -> Vec<u8> {
        self.console.save_state()
    }

    fn load_state(&mut self, state: &[u8]) -> Result<(), String> {
        self.console.load_state(state)?;
        for ui in &mut self.keypad_ui {
            ui.reset();
        }
        #[cfg(feature = "audio_filter")]
        {
            self.lp_state = [0; 2];
        }
        Ok(())
    }

    fn battery(&self) -> Option<&[u8]> {
        None
    }

    fn system_ram(&mut self) -> Option<&mut [u8]> {
        Some(&mut self.console.bus.scratch_ram)
    }
}

/// The core as a front end (libretro, Wasm, multi-core host) takes it.
pub static CORE: Core = Core { emulator: &EMULATOR, opens: Opens::Files };

/// Desktop metadata (icon and `.desktop` entry).
pub const DESKTOP: forge_app::desktop::App = forge_app::desktop::App {
    id: "ivemu",
    icon: Some(include_bytes!("../../../packaging/linux/ivemu.png")),
    entry: Some(include_str!("../../../packaging/linux/ivemu.desktop")),
};

/// Desktop entry point.
#[cfg(not(target_os = "android"))]
pub fn main() -> std::process::ExitCode {
    forge_app::desktop::set(DESKTOP);
    forge_app::standalone::main(&EMULATOR)
}

/// Android entry point (`NativeActivity`).
#[cfg(all(target_os = "android", feature = "activity"))]
#[allow(unsafe_code, reason = "the activity finds the app by this name")]
#[unsafe(no_mangle)]
fn android_main(app: forge_app::standalone::AndroidApp) {
    forge_app::standalone::android_main(&EMULATOR, app);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn default_settings_vec() -> Vec<i32> {
        SETTINGS.iter().map(|s| s.default).collect()
    }

    fn setting_index(name: &str) -> usize {
        SETTINGS.iter().position(|s| s.name == name).expect("setting exists")
    }

    #[test]
    fn sound_is_interleaved_stereo_matching_sample_and_frame_rates() {
        let rom = vec![0u8; 8192];
        for region_idx in [1, 2] {
            let mut vals = default_settings_vec();
            vals[setting_index("region")] = region_idx;
            let mut game = Game::load(&rom, &Start::for_tests(&vals)).unwrap();
            let idle = [Input::default(); PLAYERS];
            game.step(&idle).unwrap();
            game.step(&idle).unwrap();
            let stereo = game.sound();
            let expected_frames = (game.sound_rate() / game.frame_rate()).round() as i64;
            let got_frames = (stereo.len() / 2) as i64;
            assert!(
                (got_frames - expected_frames).abs() <= 2,
                "region {region_idx}: got {got_frames} stereo frames, expected ~{expected_frames}"
            );
        }
    }

    #[test]
    fn default_extras_are_off_and_zero_cost() {
        for name in ["swap_controllers", "palette", "overscan", "audio_lowpass"] {
            if let Some(s) = SETTINGS.iter().find(|s| s.name == name) {
                assert_eq!(s.default, 0, "{name} must default to 0 (Off)");
            }
        }
        assert_eq!(
            SETTINGS.iter().find(|s| s.name == "keypad_opacity").unwrap().default,
            1,
            "keypad_opacity defaults to 75%"
        );

        let rom = vec![0u8; 8192];
        let defs = default_settings_vec();
        let mut game = Game::load(&rom, &Start::for_tests(&defs)).unwrap();
        assert!(!game.has_post_processing());
        assert_eq!(game.system_ram().unwrap().len(), 240);

        let idle = [Input::default(); PLAYERS];
        game.step(&idle).unwrap();
        let (mut memory, mut scratch) = (Vec::new(), Vec::new());
        let mut screen = Screen::in_memory(&mut memory, &mut scratch);
        game.present(&mut screen).unwrap();
        assert_eq!(screen.pixels_put(), Some((WIDTH as u32, HEIGHT as u32)));
        assert_eq!(game.frame_rgba.capacity(), 0);
        #[cfg(feature = "audio_filter")]
        assert_eq!(game.filtered_audio.capacity(), 0);
    }

    #[test]
    fn swap_controllers_routes_p1_to_right_controller_live() {
        let rom = vec![0u8; 8192];
        let defs = default_settings_vec();
        let mut game = Game::load(&rom, &Start::for_tests(&defs)).unwrap();

        let mut input = [Input::default(); PLAYERS];
        input[0].buttons = 1 << 4; // P1 action_top

        game.step(&input).unwrap();
        assert!(game.console.bus.input.left.action_top);
        assert!(!game.console.bus.input.right.action_top);

        game.set(setting_index("swap_controllers"), 1);
        game.step(&input).unwrap();
        assert!(!game.console.bus.input.left.action_top);
        assert!(game.console.bus.input.right.action_top);
    }

    #[test]
    fn keypad_overlay_captures_dpad_moves_cursor_presses_key_and_draws() {
        let mut ui = new_keypad_overlay();
        let l2 = 1u32 << KEYPAD_TRIGGER_BIT;
        let south = 1u32 << KEYPAD_CONFIRM_BIT;
        let right = 1u32 << 3;
        let down = 1u32 << 1;

        // Open overlay on key 1 (0, 0).
        let open = Input { buttons: l2, ..Input::default() };
        let c0 = Game::controller_from(&open, 0, &mut ui);
        assert!(ui.is_active());
        assert_eq!(ui.cursor(), (0, 0));
        assert_eq!(c0.disc, Disc::Neutral);
        assert_eq!(c0.keypad, 0);

        // Move right -> key 2 (0, 1), then down -> key 5 (1, 1); disc must remain Neutral.
        let c1 =
            Game::controller_from(&Input { buttons: l2 | right, ..Input::default() }, 0, &mut ui);
        assert_eq!(ui.cursor(), (0, 1));
        assert_eq!(c1.disc, Disc::Neutral);

        let c2 =
            Game::controller_from(&Input { buttons: l2 | down, ..Input::default() }, 0, &mut ui);
        assert_eq!(ui.cursor(), (1, 1));
        assert_eq!(c2.disc, Disc::Neutral);

        // Press south (A) -> presses key 5 (bit 4) without triggering action_top.
        let c3 =
            Game::controller_from(&Input { buttons: l2 | south, ..Input::default() }, 0, &mut ui);
        assert_eq!(c3.keypad, 1 << 4);
        assert!(!c3.action_top);

        // Drawing onto a blank framebuffer renders visible overlay pixels in the bottom-right.
        let mut fb = vec![0u8; WIDTH * HEIGHT * 4];
        ui.draw_rgba(&mut fb, WIDTH, HEIGHT, &INTV_3X4, true, Opacity::Light);
        assert!(fb.iter().any(|&b| b != 0));

        // Releasing L2 closes overlay and restores normal disc/action control.
        let c4 = Game::controller_from(
            &Input { buttons: right | south, ..Input::default() },
            0,
            &mut ui,
        );
        assert!(!ui.is_active());
        assert_eq!(c4.disc, Disc::E);
        assert!(c4.action_top);
        assert_eq!(c4.keypad, 0);
    }

    #[cfg(feature = "palettes")]
    #[test]
    fn palette_green_lut_is_bijective_and_pal_parser_reads_binary_and_text() {
        for (i, rgba) in PALETTE_RGBA.iter().enumerate() {
            assert_eq!(usize::from(GREEN_TO_IDX[usize::from(rgba[1])]), i);
        }
        let bin48: Vec<u8> = (0u8..48).collect();
        let parsed_bin = parse_pal_bytes(&bin48).unwrap();
        assert_eq!(parsed_bin[0], [0, 1, 2, 0xFF]);
        assert_eq!(parsed_bin[15], [45, 46, 47, 0xFF]);

        let text = "# comment\n".to_owned() + &"#112233\n".repeat(16);
        let parsed_txt = parse_pal_bytes(text.as_bytes()).unwrap();
        assert_eq!(parsed_txt[0], [0x11, 0x22, 0x33, 0xFF]);
    }
}
