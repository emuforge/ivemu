# ivemu

ivemu is an Intellivision emulator core written in pure Rust. It opens cartridge images directly:
no EXEC or GROM BIOS dump is required because ivemu includes our own open-source EXEC game-engine
replacement and an original 256-card 8x8 GROM.

These pages are built from the `docs/` folder of [the repository](https://github.com/emuforge/ivemu)
at `main`. Per-game test results live in the
[compatibility database](https://emuforge.org/emulators/ivemu/compatibility/), never in these pages.

## Ecosystem

ivemu runs standalone and across the broader [emuforge](https://emuforge.org) ecosystem:

- **[emuforge frontend](https://emuforge.org/frontend/):** one multi-system app for Linux, macOS,
  Windows, Android, and iOS that downloads verified `forge-c` cores on demand and shares battery
  saves and savestates with standalone builds.
- **[emuserver](https://emuforge.org/server/):** self-hosted server for your own game library with
  in-browser play, server streaming, cross-device save sync, and pairing with the emuforge app.
- **[wasmemu](https://emuforge.org/web/):** embeddable WebAssembly player and static packager
  serving ivemu's `stable` and `nightly` browser cores at `wasmemu.emuforge.org`.

## Using and building

- **[Using ivemu](using.md)**: running games, 16-direction disc and keypad controls, menu settings, custom `.pal` palettes, extras, savestates, and platform notes.
- **[Status](status.md)**: what subsystems and apps are implemented, commandments remaining, and known gaps.
- **[Features](features.md)**: emuforge base features, Intellivision hardware coverage, and optional extras.
- **[Development](development.md)**: building, `tools/check.sh`, `ivemu-dev`, `ivemu-lab`, and EXEC boundary watching.
- **[Releasing](releasing.md)**: CI workflows, published artifacts for each platform, and local release builds.
- **[Releases](releases.md)**: versioned release notes starting from the `0.1.0` alpha baseline.

## Design

- **[Architecture](architecture.md)**: crates, clocks, memory map, subsystem interactions, frame lifecycle, and walkthroughs.
- **[Savestates](savestates.md)**: `forge-state` file envelope, `IVEM` v2 section layout, save/load protocol, and limitations.
- **[Performance](performance.md)**: bit-exact STIC and cartridge bus optimizations, methodology, and measured A/B timings.
- **[How it was made](how-it-was-made.md)**: owner decisions, agent work, staged hardware and EXEC bring-up, and verification caveats.

## Hardware and formats

- **[The hardware](hw/README.md)**: system map linking [CP1610 CPU and memory map](hw/cpu.md),
  [STIC (AY-3-8900)](hw/stic.md), [Sound (AY-3-8914 PSG)](hw/sound.md),
  [Cartridges and memory maps](hw/cartridges.md), [Hand controllers](hw/input.md),
  [Intellivoice (SP0256 / SPB640)](hw/ivoice.md), and [Built-in EXEC replacement](hw/exec.md).

ivemu is our own implementation written from General Instrument data sheets, public hardware
documentation, unit tests, and black-box boundary observations under the Mozilla Public License 2.0
(`MPL-2.0`). Full credits are in [Attribution](../ATTRIBUTION.md). No game, EXEC, GROM, or
Intellivoice RESROM bytes are included.
