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
cargo run --release -p ivemu-dev -- inspect GAME.int 300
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

With a dump of **your own** console's 8 KB Executive ROM, `ivemu-dev` (built with `--features
firmware`, off by default and excluded from published builds) identifies dumps by hash using
`forge-firmware` without reading or displaying ROM bytes
([the harness's rules](https://github.com/emuforge/harness/blob/main/guides/firmware.md)):

```
cargo build --release -p ivemu-dev --features firmware
ivemu-dev identify-firmware DUMP.bin
```

## This documentation

It is the Markdown in `docs/`, and emuforge.org makes the pages. The harness says
[how it is written](https://github.com/emuforge/harness/blob/main/guides/documentation.md).
