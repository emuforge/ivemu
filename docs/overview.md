# Intellivision games

> **Experimental:** ivemu is currently experimental and under active
> development. Core hardware and many major titles run, while deeper EXEC game
> engine, audio, and ECS support are still being iterated on.

ivemu plays Intellivision games from cartridge images (`.int`, `.bin`, `.rom`,
and `.zip`) with its own open-source EXEC and GROM replacements, so no
proprietary BIOS file is required. [Status](status.md) says how far along it is.

## Where it comes from

ivemu is our own implementation in Rust under MPL-2.0, written from public
hardware documentation, General Instrument data sheets, and black-box
observations of games. It is not ported from any other Intellivision emulator.
[The credits](../ATTRIBUTION.md) and [How it was made](how-it-was-made.md) have
the details.

## What we added

- **Pure-Rust CP1610, STIC, and Intellivoice core**, built from scratch under
  MPL-2.0 with deterministic stepping and versioned savestates
  ([Architecture](architecture.md)).
- **Shared AY-3-8914 PSG support in `forge-ym2149`**, extending forge's YM2149F
  chip crate with General Instrument's 16-step envelope, DAC curve, and
  Intellivision register layout.
- **Built-in EXEC and 256-card GROM replacements**, so cartridges run with only
  the game file.
