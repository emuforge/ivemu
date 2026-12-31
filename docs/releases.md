# Releases

Versioned release notes for ivemu. Per-game test results live in the
[compatibility database](https://emuforge.org/emulators/ivemu/compatibility/).

## 0.1.2

Shared `forge` runtime upgrade bringing the new standalone mini-frontend pause menu, cross-platform
savestate handling, Android performance hints, and `wasmemu` WebAssembly runtime integration.

- **Shared mini-frontend pause menu:** standalone builds on desktop and mobile now use `forge-app`'s
  in-game pause overlay with 16-language localization (matching OS locale automatically), DPI-aware
  landscape and portrait layouts, savestate slot cards with thumbnails, and mouse, keyboard,
  gamepad, and touch navigation.
- **Cross-platform savestates:** `forge-state` and `forge-app` now support section peek/skip and
  `EMUFORG` auto-unpack for seamless savestate sharing across standalone, `emuforge` frontend,
  `emuserver`, and `wasmemu`.
- **Android performance hints:** picks up `forge-app`'s Android ADPF `APerformanceHint` frame-pacing
  hints.
- **WebAssembly and `wasmemu`:** integrates `forge`'s shared `emuforge-worker.mjs` runtime, 180 ms
  audio ring-buffer latency cap, `soundRate` reporting on every audio packet, `wasmemu-ui.wasm`
  overlay support, and automatic publishing to `wasmemu.emuforge.org`'s `stable` channel.
- **Developer CLI and docs:** `ivemu-dev --help` now exits cleanly with status 0, `tools/check.sh`
  runs the `bins` verification step, and documentation covers the full emuforge ecosystem
  (`emuforge` frontend, `emuserver`, and `wasmemu`).

## 0.1.1

The same emulation as 0.1.0, with the newer shared app and core interface from `forge`.

- **Smaller downloads:** the Linux programs, libraries and AppImages have no debug information. CI keeps
  it apart, for reading crash reports.
- **Every button has a default key,** also one that a gamepad does not have.
- **For front ends:** core interface 0.3. A page is told the exact shape of the picture, so a game in a
  browser looks as it does in the app.
- **The app** looks at gamepads less often while there is none, which uses less of the processor.

## 0.1.0 - Alpha baseline

First alpha baseline release of ivemu, our pure-Rust Intellivision emulator core and
multi-platform app suite under MPL-2.0.

### Supported console and formats

- **Console:** Mattel Intellivision (NTSC at 59.92 Hz and PAL at 50.08 Hz) with attachable
  Intellivoice speech hardware.
- **File formats:** `.int`, `.bin` (with optional `.cfg`), `.rom` (Intellicart / Cuttle Cart 3),
  and `.zip` archives.
- **No EXEC or GROM BIOS dump required:** ivemu includes our own open-source EXEC replacement and
  original 256-card 8x8 GROM (`crates/ivemu-core/src/{exec,exec_sound,grom}.rs`).

### Published platforms and packages

- **Linux (`x86_64` and `aarch64`, both `glibc` 2.28+ and `musl`):** standalone `.AppImage` and
  `.tar.gz`, `ivemu-lab` tarball, and dual-export libretro + `forge-c` zip.
- **macOS (`universal` arm64 + x86-64):** `ivemu.app` zip and dual-export libretro + `forge-c`
  zip with RetroArch install script.
- **Windows (`x86_64`):** portable `ivemu.exe` zip (static MSVC CRT) and dual-export libretro +
  `forge-c` zip with RetroArch install script.
- **Android (`arm64`):** signed `.apk` and dual-export `ivemu_libretro_android.so` zip.
- **iOS (`arm64`):** unsigned/ad-hoc `.ipa` and `ivemu_core.framework` zip.
- **WebAssembly (`wasm32`):** zero-import `ivemu.wasm` bundle (`emuforge-wasm.mjs` and
  TypeScript definitions) with native ROM and `.zip` loading.

### Implemented hardware and firmware

- **CP1610 CPU (`crates/iv-cp1610`):** all 10-bit opcodes, `SDBD` double-byte data prefix,
  auto-incrementing `R4..R7`, stack push/pop (`PSHR`/`PULR`), interruptibility rules, and
  `INTRM`/`IAK`.
- **STIC video (AY-3-8900):** `352x224` RGBA8 output, Color Stack, Foreground/Background, and
  Colored Squares modes, 20x12 BACKTAB, 8 MOBs with half-card vertical resolution and collisions,
  Delay X/Y, Border Extension, and `$0020` Display Enable gating.
- **Sound (AY-3-8914 via `forge-ym2149`):** 3 tone channels, noise, 16-step envelope, GI
  logarithmic DAC, shuffled Intellivision register layout, and controller I/O ports A/B.
- **Cartridges:** structural PCB layout inference for headerless `.int`/`.bin` images, companion
  `.cfg` parser, Intellicart `.rom` banking (`$0040..$005F`), Mattel/ECS `$xFFF` page flipping,
  and `$8800..$8FFF` / `$D000..$D3FF` 8-bit cart RAM.
- **Built-in EXEC and GROM replacements:** native CP1610 ISR wrapper, header boot and secondary
  header boot, `$5008`/`$1F35` GRAM builder (including procedural 4x4 and chain-code modes), live
  15-bit `$5002` process scheduler, 8-object MOB motion/velocity-scale/animation/timer/collision
  engine, 12-TET music and mode-`$0C` SFX bytecode sequencer, and 256-card original GROM.
- **Intellivoice:** SPB640 64-entry 10-bit FIFO and SP0256-012 LPC-12 synthesizer for
  cartridge-streamed speech (proprietary RESROM phrase indices maintain accurate `LRQ` timing and
  output silence).

### Core and app features

- Ten savestate slots per game (`IVEM` v2 via `forge-state`), fast forward, JPEG screenshots,
  native file picker, and automatic NTSC/PAL detection from filename tags.
- Full 16-direction analog left-stick disc input, live **Swap Controllers (P1 <-> P2)** toggle,
  keyboard 12-key keypad bindings, and an `L2`-held translucent 3x4 on-screen keypad overlay for
  both players.
- Default-built app extras (zero overhead when off): built-in and custom `.pal` **Color Palette**
  support, **Overscan Crop**, and 1-pole fixed-point **Audio Low-Pass Filter**.
- Dual-export `apps/ivemu-libretro` (`retro_*` + `forge-c` v0.2 `emuforge_*` ABI) with bundled
  Intellivision controller SVG/layout assets.

### Known limitations

- Rewind is not yet available in `forge-app`.
- Entertainment Computer System (ECS) hardware and JLP flash save cartridges are deferred to
  stage 2.
- Proprietary Mattel Intellivoice RESROM phrase commands (1..63) output silence by design (while
  preserving `LRQ` timing); cartridge-streamed LPC speech synthesizes normally.
- A small number of EXEC edge cases remain partial (interrupt-driven multi-digit `$194C`/`$1951`
  keypad entry, `$143F`, and advanced SFX loop/sweep registers `$0155..$015C`).

### Links

- [Using ivemu](using.md)
- [Status](status.md)
- [Features](features.md)
- [Architecture](architecture.md)
- [Savestates](savestates.md)
- [Releasing](releasing.md)
- [Attribution](../ATTRIBUTION.md)
- [Compatibility database](https://emuforge.org/emulators/ivemu/compatibility/)

## 0.0.1

Initial tagged release introducing the dual-export `forge-c` v0.2 + libretro ABI, Intellivision
controller layout assets, EXEC velocity scale/border bounds fixes, standard Intellivision options
and default-built extras, and multi-platform CI packaging (Linux x86-64 glibc, universal macOS,
Windows x86-64, Android arm64, and WebAssembly). Linux arm64, Alpine musl, and iOS arm64 packages
were added immediately afterward for `0.1.0`.
