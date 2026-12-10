//! The ivemu compatibility lab: forge's lab of stepped consoles, wired to `ivemu-core`.
#![forbid(unsafe_code)]

use std::path::Path;
use std::process::ExitCode;

use forge_app::files;
use forge_sweep::serde_json::json;
use forge_sweep::{Buttons, Lab, Machine, NotStarted, Notes, Picture};
use ivemu_core::{
    Cartridge, Console as Intv, Controller, Disc, HEIGHT, Input, Region, Settings, WIDTH,
};

/// Supported cartridge file extensions.
const GAMES: &[&str] = &["int", "bin", "rom"];

static LAB: Lab = Lab {
    emulator: "ivemu",
    system: "intv",
    commit: env!("LAB_COMMIT"),
    games: include_str!("../games.tsv"),
    kinds: GAMES,
    identify,
    start,
};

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

fn read_cart_bytes(path: &Path) -> Result<Vec<u8>, String> {
    let is_zip =
        path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("zip"));
    if is_zip {
        // Use forge's zip reader for identity consistency on `.int`/`.bin`/`.rom` payload.
        files::read_game(path, GAMES)
    } else {
        files::read_game(path, GAMES)
    }
}

fn identify(path: &Path) -> Result<String, String> {
    Ok(ivemu_core::lab::identify(&read_cart_bytes(path)?))
}

fn start(path: &Path) -> Result<Box<dyn Machine>, NotStarted> {
    let is_zip =
        path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("zip"));
    let game = if is_zip {
        std::fs::read(path).map_err(|_| NotStarted::File)?
    } else {
        files::read_game(path, GAMES).map_err(|_| NotStarted::File)?
    };
    let cartridge = Cartridge::load(&game).map_err(|e| NotStarted::Game(e.to_string()))?;
    let name = path.file_name().and_then(|n| n.to_str());
    let region = name.and_then(region_from_name).unwrap_or(Region::Ntsc);
    let settings = Settings { region, ram_fill: 0, intellivoice: true };
    let console = Intv::from_cartridge(cartridge, &settings);
    Ok(Box::new(Console { console }))
}

struct Console {
    console: Intv,
}

/// Maps lab probe buttons onto Intellivision Player 1 (left) hand controller inputs:
/// - `start`: Keypad `1` (selects 1-player / speed 1 on Mattel and licensed setup screens)
/// - `yes`: Top side action button (advances EXEC title screen & fires in-game)
/// - `no`: Keypad Enter (confirms prompts that expect `1` followed by Enter)
/// - `up`/`down`/`left`/`right`: 8-way control disc on Player 1
///
/// On Intellivision hardware, keypad keys share the 8-bit switch matrix with the disc and side
/// buttons, so pressing a keypad key suppresses simultaneous disc/action lines to keep the port
/// code valid. Keypad and action presses go to Player 1 only so cartridges scanning both
/// controllers on menus (such as Pole Position) do not see duplicate keypad presses on the same
/// frame, while disc motion is mirrored to Player 2 for two-player arena games (such as Triple
/// Action).
fn held(buttons: Buttons) -> Input {
    let Buttons { start, yes, no, right, left, up, down } = buttons;
    let mut keypad = 0u16;
    if start {
        keypad |= 1 << 0; // Key 1
    } else if no {
        keypad |= 1 << 11; // Enter
    }
    let (disc, action_top) = if keypad != 0 {
        (Disc::Neutral, false)
    } else {
        (Disc::from_dpad(up, down, left, right), yes)
    };
    let left_ctrl =
        Controller { disc, action_top, action_left: false, action_right: false, keypad };
    let right_ctrl = Controller { disc, ..Controller::default() };
    Input { left: left_ctrl, right: right_ctrl }
}

impl Machine for Console {
    fn rate(&self) -> f64 {
        self.console.frame_rate()
    }

    fn run_frame(&mut self, buttons: Buttons) -> Result<(), String> {
        self.console.run_frame(held(buttons));
        Ok(())
    }

    fn picture(&self) -> Picture {
        Picture { width: WIDTH, height: HEIGHT, rgb: self.console.picture_rgb() }
    }

    fn save_state(&mut self) -> Vec<u8> {
        self.console.save_state()
    }

    fn load_state(&mut self, state: &[u8]) -> Result<(), String> {
        self.console.load_state(state)
    }

    fn notes(&self) -> Option<Notes> {
        let cartridge = self.console.cartridge();
        let what = json!({
            "region": format!("{:?}", self.console.settings().region),
            "layout": cartridge.layout_name(),
            "rom_words": cartridge.rom_words(),
        });
        Some(Notes { look: false, what })
    }
}

fn main() -> ExitCode {
    forge_sweep::main(&LAB)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_of_games_is_as_it_should_be() {
        forge_sweep::games::check(LAB.games).unwrap();
    }

    fn folder(test: &str) -> std::path::PathBuf {
        let folder = std::env::temp_dir().join(format!("ivemu-lab-{test}-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    fn minimal_rom() -> Vec<u8> {
        vec![0u8; 8192]
    }

    #[test]
    fn a_game_runs_and_goes_on_the_same_from_its_state() {
        let folder = folder("steady");
        let game = folder.join("Test (USA, Europe).int");
        std::fs::write(&game, minimal_rom()).unwrap();
        let start_fn = || start(&game).map_err(|why| format!("{why:?}"));
        let found = forge_sweep::steady(&start_fn, 4).unwrap();
        assert!(found.is_steady(), "{found}");
        let _ = std::fs::remove_dir_all(folder);
    }
}
