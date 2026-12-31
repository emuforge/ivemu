# Using ivemu

How to run Intellivision games, use the 16-direction disc and 12-key keypad on keyboard or
gamepad, configure settings and custom palettes, manage savestates, and run ivemu across
supported platforms.

## Starting a game

ivemu opens Intellivision cartridge images in `.int`, `.bin` (with an optional companion `.cfg`
file), `.rom` (Intellicart / Cuttle Cart 3), or inside `.zip` archives. No EXEC or GROM BIOS file
is required: ivemu boots games using its built-in EXEC replacement and original 256-card GROM.

- **Graphical picker:** start `ivemu` with no arguments (from your desktop menu, Finder/Dock on
  macOS, or the app icon on Android/iOS) to open a native file picker.
- **Command line:**

```sh
ivemu path/to/game.int [options]
```

Common command-line options (shared across `forge-app` emulators):

| Option | Effect |
|---|---|
| `--data-dir DIR` | Override the data folder (settings, controls, palettes, states, screenshots) |
| `--fullscreen` | Start in fullscreen and save the setting |
| `--volume N` | Set output volume (`0` to `100`) for this run |
| `--state N\|FILE` | Start directly from savestate slot `0`..`9` or a `.state` file |
| `--log LEVEL` | Log verbosity: `off`, `error`, `warn`, `info` (default), `debug`, `trace` |
| `--frames N` | Exit after `N` frames (for automated runs) |
| `--screenshot-at N` | Save a screenshot at frame `N` |
| `--screenshot-dir DIR` | Directory for screenshots (default: `screenshots/` in the data folder) |
| `--control[=PATH]` | Open a local Unix control socket alongside the window |
| `--core` | Run front-end core mode over stdin/stdout |
| `--install-desktop` | Install the Linux desktop entry and icon in `~/.local/share` |
| `--install-libretro DIR` | Copy the bundled libretro core and `.info` file into `DIR` |
| `--version`, `--help` | Print build version/commit or command-line help |

## Controls

Up to two Intellivision hand controllers are supported through `forge-app`, with keyboard support
for port 1. All bindings can be customized from the menu's **Controls** page and are saved to
`controls.txt`. Because many Intellivision titles use the left or right port for Player 1, you can
swap ports live at any time via **Swap Controllers (P1 <-> P2)**.

### Emulator hotkeys

| Key / Input | Action |
|---|---|
| `F1`, `Escape`, or gamepad Guide button | Open or close the menu (pauses the game) |
| `F2` / `F4` | Save / load state in the current slot |
| `F6` / `F7` | Previous / next savestate slot (`0` to `9`) |
| `Tab` (hold) | Fast forward |
| `F11`, `Alt+Enter`, or double-click | Toggle fullscreen |
| `F12` | Save a JPEG screenshot |

### Default hand-controller mapping

| Gamepad (by position) | Keyboard (Port 1) | Intellivision control |
|---|---|---|
| Left analog stick | - | Full 16-direction Gray-code control disc |
| D-pad | Arrow keys | 8-direction control disc |
| South / West / East | `Z` / `C` / `X` (default bindings) | Top / Bottom-left / Bottom-right side action buttons |
| Start / Select | `Enter` (or Numpad `Enter`) / `Backspace` (or `Delete`) | Keypad `Enter` / `Clear` |
| North / `L1` / `R1` | `1` / `2` / `3` | Quick keypad keys `1` / `2` / `3` |
| - | `0`..`9` (top row or numpad) | Full 12-key keypad (`0`..`9`, `Clear`, `Enter`) |
| `L2` (hold) | (bindable) | On-screen 3x4 keypad overlay (`keypad`) |

### On-screen keypad overlay

Hold `L2` (left trigger) on either player's gamepad to open a translucent 3x4 Intellivision keypad
overlay (`1`..`9`, `Clear`, `0`, `Enter`). Move the highlight with the D-pad or left stick and
press South (`action_top`) to press the highlighted key. While open, D-pad/stick/action inputs are
captured by the overlay so you do not accidentally move or fire in the game, while Start (`Enter`)
and Select (`Clear`) remain directly active.

## Settings

Press `F1`, `Escape`, or the gamepad Guide button in standalone mode to open the shared
`forge-app` mini-frontend pause menu. It supports gamepad, keyboard, mouse, and touch navigation
across 16 languages (matching the OS locale automatically), with DPI-aware landscape and portrait
layouts, ten savestate slot cards with thumbnails, and categorized display, audio, core, controls,
and touch settings.

The menu contains shared `forge-app` settings (Fullscreen, Aspect, VSync, Show FPS, Volume) plus
the Intellivision and extra settings below (defined in `apps/ivemu/src/lib.rs`):

| Setting | Values (default first) | Applies | Notes |
|---|---|---|---|
| Region | `Auto`, `NTSC (60 Hz)`, `PAL (50 Hz)` | On reset | `Auto` reads region tags from the filename and defaults to NTSC (59.92 Hz) |
| Swap Controllers (P1 <-> P2) | `Off`, `On` | Immediately | Swaps Left (`$01FF`) and Right (`$01FE`) hand controller ports live |
| Keypad Opacity | `Low`, `Medium` (default), `High`, `Opaque` | Immediately | Transparency of the `L2`-held 3x4 keypad overlay |
| Color Palette | `Standard NTSC`, `Vibrant`, `Muted`, plus custom `.pal` files (`palettes` extra) | Immediately | Drop custom 16-color `.pal` files (48-byte RGB, 64-byte RGBA, or text hex/decimal RGB lines) into `<data-dir>/palettes/` |
| Overscan Crop | `Off`, `Small`, `Medium`, `Large` (`overscan` extra) | Immediately | Crops outer STIC border pixels |
| Audio Low-Pass Filter | `Off`, `On` (`audio_filter` extra) | Immediately | 1-pole ~4.5 kHz fixed-point RC low-pass filter on the 48 kHz stereo mix |
| Intellivoice | `On`, `Off` | On reset | Attaches or removes the SP0256/SPB640 Intellivoice module at `$0080..$0081` |

When `Color Palette` is `Standard NTSC`, `Overscan Crop` is `Off`, and neither keypad overlay is
open, ivemu copies the core's `352x224` RGBA8 framebuffer directly to the screen with zero
intermediate buffers. Default aspect ratio is `4:3`.

## Data directory and savestates

Default location: `$XDG_DATA_HOME/ivemu` (or `~/.local/share/ivemu`) on Linux, standard app data
paths on macOS and Windows, and app-private storage on Android and iOS.

| Path | Contents |
|---|---|
| `settings.txt`, `controls.txt` | Saved menu settings and controller bindings (`name = value`) |
| `palettes/` | Optional user-supplied 16-color `.pal` files |
| `screenshots/` | JPEG screenshots captured with `F12` |
| `states/<game id>/` | Ten savestate slots (`slot0.state`..`slot9.state`) and thumbnail images |

See [Savestates](savestates.md) for the exact `forge-state` envelope and `IVEM` v2 section layout.

## Platform notes and the emuforge ecosystem

- **Linux (x86-64 and arm64, glibc and musl):** Portable `.AppImage` and `.tar.gz` packages.
- **macOS (universal arm64 + x86-64):** Unpack `ivemu.app` from the `.zip`. Pre-releases are
  ad-hoc signed; allow once in Privacy & Security or remove `com.apple.quarantine`.
- **Windows (x86-64):** Portable `.zip` with `ivemu.exe` (static MSVC CRT).
- **Android (arm64):** Signed `.apk` and `ivemu_libretro_android.so` zip for RetroArch.
- **iOS (arm64):** Unsigned/ad-hoc `.ipa` and `ivemu_core.framework` zip.
- **WebAssembly (`wasm32`) and [wasmemu](https://emuforge.org/web/):** Zero-import `ivemu.wasm`
  module paired with `forge`'s shared `emuforge-worker.mjs` runtime and `wasmemu-ui.wasm`
  in-game overlay. Published automatically to the `stable` and `nightly` channels at
  `wasmemu.emuforge.org` for embedding with `<emuforge-player>` or bundling with `wasmemu-pack`.
- **[emuforge frontend](https://emuforge.org/frontend/):** Multi-system desktop and mobile app
  that fetches ivemu's SHA-256-verified `forge-c` core on demand and shares saves and savestates
  with standalone builds.
- **[emuserver](https://emuforge.org/server/):** Self-hosted library server that plays your games
  in any browser via WebAssembly or streams them from the server, pairs with the emuforge app for
  native playback, and syncs saves and savestates across devices.
- **Libretro and `forge-c` (`apps/ivemu-libretro`):** Dual-export dynamic library
  (`ivemu_libretro.so`, `.dylib`, `.dll`, or `_android.so`) exporting both the libretro ABI
  (`retro_*`) and emuforge's native `forge-c` C ABI (`emuforge_*`), bundled with
  `ivemu_libretro.info` and platform RetroArch install scripts.
