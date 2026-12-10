# Development

You need the Rust toolchain that `rust-toolchain.toml` names.

```
cargo build --release
cargo test --workspace
tools/check.sh          # everything CI runs; before every push
tools/check.sh clippy   # only one of its parts: format, clippy, tests, licenses or markdown
```

`tools/check.sh` also needs two tools:

```
cargo install --locked cargo-deny
cargo install --locked --git https://github.com/emuforge/forge forge-docs
```

## Developer tools

`ivemu-dev` provides headless inspection, verification, and benchmarking:

```
cargo run --release -p ivemu-dev -- inspect GAME.int --frames 300 --backtab
cargo run --release -p ivemu-dev -- inspect GAME.int --frames 900 --script "45-51:act,70-76:k1,95-101:enter" --trace-play
cargo run --release -p ivemu-dev -- reload GAME.int 240
cargo run --release -p ivemu-dev -- verify GAME.int 120
cargo run --release -p ivemu-dev -- core GAME.int 3000
cargo run --release -p ivemu-dev -- survey /path/to/roms 180
```

`ivemu-lab` runs compatibility sweeps and determinism checks against `apps/ivemu-lab/games.tsv`:

```
cargo run --release -p ivemu-lab -- steady GAME.int --seconds 10
cargo run --release -p ivemu-lab -- sweep /path/to/roms --jobs 8 --seconds 25 --out /tmp/sweep
```

## Watching the original EXEC

With a dump of **your own** console's 8 KB Executive ROM (and optionally 2 KB GROM), `ivemu-dev`
(built with `--features firmware`, off by default and excluded from published builds) identifies
dumps by hash and watches the original EXEC strictly at call boundaries using `forge-firmware`
without reading or displaying ROM bytes
([the harness's rules](https://github.com/emuforge/harness/blob/main/guides/firmware.md)):

```
cargo build --release -p ivemu-dev --features firmware
ivemu-dev identify-firmware DUMP.bin
ivemu-dev compare GAME.zip --firmware EXEC.bin --grom GROM.bin --frames 600
ivemu-dev fw-sweep /path/to/roms --firmware EXEC.bin --grom GROM.bin --frames 900 --jobs 8 --out /tmp/ivemu-fw/sweep
ivemu-dev fw-diff GAME.zip --firmware EXEC.bin --grom GROM.bin --frames 450 --shots 150,300 --psg-trace --out /tmp/ivemu-fw/diff
ivemu-dev fw-grom /path/to/roms --firmware EXEC.bin --grom GROM.bin --frames 450 --jobs 8
ivemu-dev fw-snap GAME.zip --firmware EXEC.bin --grom GROM.bin --frames 300 --out /tmp/ivemu-fw/snap.png --wav /tmp/ivemu-fw/snap.wav
```

Keep `--out` outside any git repository (`ivemu-dev` refuses paths inside a repository).

## This documentation

It is the Markdown in `docs/`, and emuforge.org makes the pages. The harness says
[how it is written](https://github.com/emuforge/harness/blob/main/guides/documentation.md).
