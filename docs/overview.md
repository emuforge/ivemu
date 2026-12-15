# Intellivision games

ivemu plays Intellivision games from `.int`, `.bin` (with optional `.cfg`), `.rom`, and `.zip`
cartridge images on NTSC and PAL machines. **No EXEC or GROM BIOS dump is needed:** ivemu includes
our own open-source EXEC replacement and original 256-card 8x8 GROM so a game file is all that is
required. See [Status](status.md) and [How it was made](how-it-was-made.md).

## Where it comes from

ivemu is our own implementation in pure Rust under MPL-2.0, written from General Instrument data
sheets (CP-1600, AY-3-8900, AY-3-8910/8914, SP0256), public hardware documentation, unit tests,
and black-box boundary observations rather than ported from another Intellivision emulator.
[The credits](../ATTRIBUTION.md) list each source, with our thanks.

## What we added

- **Built-in EXEC and 256-card GROM replacements (no BIOS needed):** native CP1610 ISR wrapper,
  cartridge header and `$5008`/`$1F35` GRAM builder (including procedural 4x4 and chain-code
  modes), live 15-bit `$5002` process scheduler, 8-object MOB motion/animation/timer/collision
  engine, 12-TET music and mode-`$0C` SFX bytecode sequencer, and an original 256-card 8x8 GROM
  ([EXEC](hw/exec.md)).
- **Pure-Rust CP1610, STIC, and Intellivoice core:** custom 10-bit CP1610 CPU (`iv-cp1610`),
  pixel-accurate STIC Color Stack, Foreground/Background, Colored Squares, and MOB collisions,
  structural PCB layout inference for headerless ROMs, and SP0256/SPB640 Intellivoice LPC-12
  hardware ([Architecture](architecture.md)). Bit-exact STIC playfield packing and cartridge
  fetch fast paths cut frame time by 54.7% (2.21x geometric mean speedup across 10 diverse titles,
  24.9 to 65.0 us/frame on Ryzen 9 5950X, 0 frame diffs across 2,400 frames per title;
  [Performance](performance.md)).
- **Shared AY-3-8914 PSG support in `forge-ym2149`:** General Instrument's 16-step envelope,
  logarithmic DAC curve, period-0 wrap, shuffled register layout, and controller I/O ports
  ([Sound](hw/sound.md)).
- **Gamepad-friendly Intellivision controls and extras:** 16-direction analog left-stick disc
  input, live P1/P2 controller swap, an `L2`-held 3x4 on-screen keypad overlay for both players,
  built-in and custom `.pal` color palettes, overscan crop, and an optional analog low-pass audio
  filter ([Using ivemu](using.md)).
- **Cross-platform builds and cores:** standalone apps for Linux (x86-64/arm64, glibc/musl),
  universal macOS, Windows x86-64, Android arm64, and iOS arm64; dual-export libretro + `forge-c`
  core libraries; zero-import WebAssembly (`wasm32`); plus `ivemu-lab` and `ivemu-dev`
  ([Releasing](releasing.md)).
