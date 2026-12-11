# Intellivision games

ivemu plays Intellivision games from cartridge images (`.int`, `.bin` with optional `.cfg`,
`.rom`, and `.zip`) with its own open-source EXEC and GROM replacements, so no proprietary BIOS
file is required. [Status](status.md) says how far along it is.

## Where it comes from

ivemu is our own implementation in Rust under MPL-2.0, written from General Instrument data sheets,
public hardware documentation, and black-box observations of games and firmware boundaries. It is
not ported from any other Intellivision emulator. [The credits](../ATTRIBUTION.md) and
[How it was made](how-it-was-made.md) have the details.

## What we added

- **Built-in EXEC and 256-card GROM replacements**, so cartridges run with only the game file:
  native CP1610 ISR wrapper, cartridge header and `$5008`/`$1F35` GRAM builder, live 15-bit `$5002`
  process scheduler, 8-object MOB motion/timer/collision engine, 12-TET music and SFX bytecode
  sequencer, and an original 256-card 8x8 GROM ([EXEC](hw/exec.md)).
- **Pure-Rust CP1610, STIC, and Intellivoice core**, built from scratch under MPL-2.0 with
  pixel-accurate STIC modes and collisions, structural PCB layout inference, deterministic
  stepping, and versioned savestates ([Architecture](architecture.md)).
- **Shared AY-3-8914 PSG support in `forge-ym2149`**, extending forge's YM2149F chip crate with
  General Instrument's 16-step envelope, DAC curve, and Intellivision register layout
  ([Sound](hw/sound.md)).
- **Gamepad-friendly Intellivision controls**, pairing 16-direction analog left-stick disc input
  with an `L2`/`LT` on-screen 3x4 keypad overlay across standalone, libretro, Android, and WebAssembly.
