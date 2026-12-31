# Development

How to build, check, run headless inspection and firmware boundary tools, and run the
compatibility lab locally.

## Prerequisites and checks

ivemu targets the Rust toolchain in `rust-toolchain.toml` (Rust `1.90`, edition 2024).

```sh
cargo build --release
cargo test --workspace
./tools/check.sh          # everything CI runs; run before every push
./tools/check.sh clippy   # single stages: format, clippy, tests, bins, licenses, markdown
```

`tools/check.sh` requires `cargo-deny` and `forge-docs`:

```sh
cargo install --locked cargo-deny
cargo install --locked --git https://github.com/emuforge/forge forge-docs
```

To build Rustdoc locally:

```sh
cargo doc --workspace --no-deps --open
```

## Building and running apps

- **Standalone app (`apps/ivemu`):**

```sh
cargo run --release -p ivemu -- path/to/game.int
```

- **Dual-export Libretro and `forge-c` library (`apps/ivemu-libretro`):**

```sh
cargo build --release -p ivemu-libretro
```

- **WebAssembly core (`apps/ivemu-wasm`):**

```sh
rustup target add wasm32-unknown-unknown
cargo build --release --target wasm32-unknown-unknown -p ivemu-wasm
```

## Developer tools (`ivemu-dev`)

`ivemu-dev` provides headless inspection, scripted input replay, EXEC call surveys, savestate
determinism checks, and benchmarking:

```sh
cargo run --release -p ivemu-dev -- inspect GAME.int --frames 300 --backtab
cargo run --release -p ivemu-dev -- inspect GAME.int --frames 900 --script "45-51:act,70-76:k1,95-101:enter" --trace-play
cargo run --release -p ivemu-dev -- reload GAME.int 240
cargo run --release -p ivemu-dev -- verify GAME.int 120
cargo run --release -p ivemu-dev -- core GAME.int 3000
cargo run --release -p ivemu-dev -- survey /path/to/roms 180
```

## Watching the original EXEC (`--features firmware`)

With a dump of **your own** console's 8 KB Executive ROM (and optionally 2 KB GROM), `ivemu-dev`
built with the off-by-default `firmware` Cargo feature (excluded from every published build)
identifies dumps by SHA-1 hash and watches the original EXEC strictly at call boundaries via
`forge-firmware` without reading or displaying ROM bytes
([guides/firmware.md](https://github.com/emuforge/harness/blob/main/guides/firmware.md)):

```sh
cargo build --release -p ivemu-dev --features firmware
ivemu-dev identify-firmware DUMP.bin
ivemu-dev compare GAME.zip --firmware EXEC.bin --grom GROM.bin --frames 600
ivemu-dev fw-sweep /path/to/roms --firmware EXEC.bin --grom GROM.bin --frames 900 --jobs 8 --out /tmp/ivemu-fw/sweep
ivemu-dev fw-diff GAME.zip --firmware EXEC.bin --grom GROM.bin --frames 450 --shots 150,300 --psg-trace --out /tmp/ivemu-fw/diff
ivemu-dev fw-grom /path/to/roms --firmware EXEC.bin --grom GROM.bin --frames 450 --jobs 8
ivemu-dev fw-snap GAME.zip --firmware EXEC.bin --grom GROM.bin --frames 300 --out /tmp/ivemu-fw/snap.png --wav /tmp/ivemu-fw/snap.wav
```

Keep `--out` outside any git repository (`ivemu-dev` refuses paths inside a repository).

## Compatibility lab (`ivemu-lab`)

`ivemu-lab` runs compatibility sweeps and determinism checks against `apps/ivemu-lab/games.tsv`
via `forge-sweep`:

```sh
cargo run --release -p ivemu-lab -- steady GAME.int --seconds 10
cargo run --release -p ivemu-lab -- sweep /path/to/roms --jobs 8 --seconds 25 --out /tmp/sweep
```
