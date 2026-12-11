//! ivemu's standalone mode. The app shell is forge's: this defines the Intellivision's controls,
//! settings, file formats, and joins `ivemu-core` to `forge-app`.
//!
//! Exposed as a library so Android, libretro, WebAssembly, and multi-core front ends all reuse
//! the exact same [`CORE`] and [`EMULATOR`].
#![deny(unsafe_code)]

use forge_app::screen::Screen;
use forge_app::standalone::{
    Axis, Button, Console, Core, Emulator, Input, Opens, PLAYERS, Setting, Start, Values,
};
use ivemu_core::{
    AUDIO_RATE, Cartridge, Console as Intv, Controller, Disc, HEIGHT, Input as Held, Region,
    Settings, WIDTH,
};

mod keypad;
use keypad::KeypadOverlay;

const fn button(name: &'static str, pad: &'static str) -> Button {
    Button { name, pad }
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

static SETTINGS: [Setting; 2] = [
    Setting {
        name: "region",
        label: "Region",
        values: Values::Choice(&["Auto", "NTSC (60 Hz)", "PAL (50 Hz)"]),
        default: 0,
        at_reset: true,
        on_controls: false,
        excludes: "",
        per_game: false,
    },
    Setting {
        name: "intellivoice",
        label: "Intellivoice",
        values: Values::Choice(&["On", "Off"]),
        default: 0,
        at_reset: true,
        on_controls: false,
        excludes: "",
        per_game: false,
    },
];

/// What `forge-app` runs.
pub static EMULATOR: Emulator = Emulator {
    name: "ivemu",
    version: env!("CARGO_PKG_VERSION"),
    commit: option_env!("EMUFORGE_BUILD_COMMIT"),
    files: &["int", "bin", "rom", "zip"],
    buttons: &BUTTONS,
    own_screen: false,
    settings: &SETTINGS,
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

struct Game {
    console: Intv,
    /// Player 1 keypad bitmask from the host keyboard.
    host_keypad: u16,
    /// Per-player on-screen gamepad keypad overlays (Player 1 = index 0, Player 2 = index 1).
    keypad_ui: [KeypadOverlay; 2],
    /// Raw cartridge bytes (used for savestate identity).
    data: Vec<u8>,
}

impl Game {
    fn load(game: &[u8], start: &Start) -> Result<Self, String> {
        let cartridge = Cartridge::load(game).map_err(|e| e.to_string())?;
        let region = match start.settings()[0] {
            1 => Region::Ntsc,
            2 => Region::Pal,
            _ => start.game_name().and_then(region_from_name).unwrap_or(Region::Ntsc),
        };
        let intellivoice = start.settings()[1] == 0;
        let settings = Settings { region, ram_fill: 0, intellivoice };
        let console = Intv::from_cartridge(cartridge, &settings);
        Ok(Self {
            console,
            host_keypad: 0,
            keypad_ui: [KeypadOverlay::default(), KeypadOverlay::default()],
            data: game.to_vec(),
        })
    }

    fn controller_from(
        input: &Input,
        extra_keypad: u16,
        overlay: &mut KeypadOverlay,
    ) -> Controller {
        let (overlay_open, overlay_keypad) =
            overlay.update(input, KEYPAD_TRIGGER_BIT, KEYPAD_CONFIRM_BIT);
        if overlay_open {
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
        let left = Self::controller_from(&input[0], self.host_keypad, &mut self.keypad_ui[0]);
        let right = Self::controller_from(&input[1], 0, &mut self.keypad_ui[1]);
        self.console.run_frame(Held { left, right });
        Ok(())
    }

    fn reset(&mut self) -> bool {
        self.console.reset();
        true
    }

    fn present(&mut self, screen: &mut Screen<'_>) -> Result<(), String> {
        let into = screen.pixels(WIDTH as u32, HEIGHT as u32);
        into.copy_from_slice(self.console.framebuffer());
        self.keypad_ui[0].draw(into, WIDTH, HEIGHT, true);
        self.keypad_ui[1].draw(into, WIDTH, HEIGHT, false);
        Ok(())
    }

    fn square(&self) -> f64 {
        4.0 / 3.0
    }

    fn sound(&self) -> &[i16] {
        self.console.audio_samples()
    }

    fn sound_rate(&self) -> f64 {
        f64::from(AUDIO_RATE)
    }

    fn frame_rate(&self) -> f64 {
        self.console.frame_rate()
    }

    fn set(&mut self, _setting: usize, _value: i32) {}

    fn save_state(&mut self) -> Vec<u8> {
        self.console.save_state()
    }

    fn load_state(&mut self, state: &[u8]) -> Result<(), String> {
        self.console.load_state(state)
    }

    fn battery(&self) -> Option<&[u8]> {
        None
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

    #[test]
    fn sound_is_interleaved_stereo_matching_sample_and_frame_rates() {
        let rom = vec![0u8; 8192];
        for region_idx in [1, 2] {
            let mut game = Game::load(&rom, &Start::for_tests(&[region_idx, 0])).unwrap();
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
    fn keypad_overlay_captures_dpad_moves_cursor_presses_key_and_draws() {
        let mut ui = KeypadOverlay::default();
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
        ui.draw(&mut fb, WIDTH, HEIGHT, true);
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
}
