# Status

What is implemented today and what is not. [Roadmap](../ROADMAP.md) describes upcoming work.
Per-game test results belong strictly in the
[compatibility database](https://emuforge.org/emulators/ivemu/compatibility/), never here.

## The console

| Subsystem | Crate | State |
|---|---|---|
| CP1610 CPU | `crates/iv-cp1610` | Implemented: all 10-bit opcodes, `SDBD` double-byte data prefix, auto-increment `R4..R7`, stack push/pop (`PSHR`/`PULR`), interruptibility rules, and `INTRM`/`IAK` ([CP1610 CPU](hw/cpu.md)) |
| STIC (AY-3-8900) | `crates/ivemu-core` | Implemented: `352x224` RGBA8 output (16 px border + `320x192` playfield), Color Stack, Foreground/Background, and Colored Squares modes, 20x12 BACKTAB, 8 MOBs (sizing, flipping, priority, visibility, interaction), pixel-accurate MOB-MOB/MOB-BG/MOB-Border collisions, Delay X/Y, Border Extension, Display Enable (`$0020`) handshake, and blanked-screen GRAM/STIC access ([STIC](hw/stic.md)) |
| GROM and GRAM | `crates/ivemu-core` | Implemented: original 256-card 8x8 GROM drawn in Rust (`grom.rs`) plus 64-card writable GRAM (`$3800..$39FF`) |
| Sound (AY-3-8914) | `forge-ym2149` | Implemented (`Chip::Ay38914`): 3 tone channels, noise, 16-step envelope with 6-bit volume/shift encoding, shuffled register map (`R0..R15`), period-0 max wrap, and direction-gated I/O ports A/B ([Sound](hw/sound.md)) |
| Hand controllers | `crates/ivemu-core` | Implemented: two 16-direction Gray-code discs (with analog left-stick 16-way support), 3 side action buttons, and 12-key keypads wired to AY-3-8914 ports (`$01FF` left, `$01FE` right) ([Hand controllers](hw/input.md)) |
| Cartridges | `crates/ivemu-core` | Implemented: `.int`, `.bin` (+ `.cfg`), `.rom` (Intellicart/CC3), and `.zip`; structural PCB layout inference for 4K to 24K+ layouts, Intellicart `$0040..$005F` banking, Mattel/ECS `$xFFF` page flipping, and `$8800..$8FFF` / `$D000..$D3FF` 8-bit cart RAM ([Cartridges](hw/cartridges.md)) |
| Built-in EXEC | `crates/ivemu-core` | Implemented: native CP1610 ISR wrapper (`$1004..$101D`), `$4800`/`$7000` direct boot, `$5000..$501B` header parsing, `$500C` bit-7 post-title hooks (`JR R5` and `PULR R7`/`PULR R5` skip-title stack), `$1041`/`$106C` secondary header boot, `$5008`/`$1F35` GRAM builder (GROM banks + procedural 4x4/chain-code modes), `$0102` 20 Hz divider, live 15-bit `$5002` process scheduler, 8-object MOB motion/animation/timer/collision engine (velocity scale `$0115`, bit-15 hold, software border bounds), synchronous input dispatch, mode-`$0C` SFX bytecode and 12-TET music sequencer, and boundary-verified math/print/object routines ([EXEC](hw/exec.md)) |
| Intellivoice | `crates/ivemu-core` | Implemented: SPB640 64-entry FIFO (`$0081`) and SP0256-012 LPC-12 vocal tract synthesizer (`$0080`) for cartridge-streamed speech; proprietary RESROM phrase commands (1..63) hold accurate `LRQ` busy timing while outputting silence ([Intellivoice](hw/ivoice.md)) |
| ECS | None yet | Deferred to stage 2 (2 KB RAM, second AY-3-8917 PSG, keyboard/synth, ECS EXEC-BASIC) |
| Regions | `crates/ivemu-core` | Implemented: NTSC (59.92 Hz, 14,934 cycles/frame) and PAL (50.08 Hz, 19,968 cycles/frame) |
| Savestates | `crates/ivemu-core` | Implemented: full console state in `forge-state` (`IVEM` v2), verified deterministic by `ivemu-lab steady` and `ivemu-dev reload` ([Savestates](savestates.md)) |

## The app

| App | Crate | State |
|---|---|---|
| Standalone app | `apps/ivemu` | Implemented on `forge-app`: Linux (x86-64/arm64, glibc/musl), universal macOS, Windows x86-64, Android arm64, iOS arm64; 16-way analog disc, live P1/P2 swap, `L2`-held 3x4 keypad overlay, 10 savestate slots, fast forward, default-built extras (`palettes` including custom `.pal`, `overscan`, `audio_filter`) |
| Libretro and `forge-c` core | `apps/ivemu-libretro` | Implemented: dual-export dynamic library (`retro_*` + `forge-c` C ABI `emuforge_*`) with bundled Intellivision controller SVG/layout assets |
| WebAssembly core | `apps/ivemu-wasm` | Implemented: zero-import `wasm32-unknown-unknown` core via `forge-wasm` |
| Compatibility lab | `apps/ivemu-lab` | Implemented on `forge-sweep`: unattended sweeps, `steady` determinism checks, and compatibility batch packing |
| Developer CLI | `apps/ivemu-dev` | Implemented: `inspect` (`--backtab`, `--script`, `--trace-play`, `--shot`), `reload`, `verify`, `core`, `survey`, plus opt-in `--features firmware` (`identify-firmware`, `compare`, `fw-sweep`, `fw-diff`, `fw-grom`, `fw-snap`) |

## Commandments not kept yet

Against [emuforge's ten commandments](https://github.com/emuforge/harness/blob/main/guides/commandments.md):

| | Missing |
|---|---|
| 1. The interface | Settings and controller mappings live in `apps/ivemu/src/lib.rs` over `ivemu-core`; `Region` and `Intellivoice` apply on reset |
| 2. One binary | Standalone binaries and dual-export libretro/`forge-c` libraries are packaged separately by forge's release scripts |
| 3. Hardware completeness | ECS hardware is deferred to stage 2; proprietary Intellivoice RESROM phrases are silent; EXEC interrupt-driven multi-digit keypad entry (`$18FF`/`$194C`/`$1951`) uses a single-digit prompt shortcut |
| 5. The base | Rewind is not yet implemented in `forge-app` |
| 6. Savestates | A unit test does not yet snapshot the exact serialized byte layout (`shape_hash`) of `IVEM` |
| 8. Standard build and speed | No automated CI speed or TAS movie benchmark gate yet |
| 9. Tested in every mode | CI has no ROM files, so `ivemu-lab`, `--core`, and libretro/Wasm gameplay checks run locally rather than in CI |

## Known gaps and guesses

Each guess is marked in the code with what it rests on:

- **No physical hardware probe:** ivemu has not yet been measured on a physical Intellivision with
  a logic analyzer or bus probe.
- **EXEC game engine coverage:** boundary-compared against a developer's own 8 KB base EXEC dump
  using `forge-firmware`. Remaining gaps include interrupt-driven multi-digit keypad entry
  (`$194C`/`$1951`), `$143F`, a small tail of rarely called sub-entries, and advanced SFX
  loop/sweep registers (`$0155..$015C`) ([EXEC](hw/exec.md)).
- **STIC cycle timing:** VBlank Period 1 (`2,900` cycles NTSC for STIC registers), VBlank Period 2
  (`3,796` cycles for GRAM/GROM and `SR1`), and active display (`11,138` cycles) are modeled at
  window boundaries rather than exact per-scanline `BUSRQ` cycle stealing.
- **Original GROM cards 96..255:** drawn from scratch by documented geometric/sprite role; titles
  that rely on exact Mattel artwork in upper GROM cards may show visual differences.
- **Intellivoice RESROM:** Mattel's built-in 2 KB phrase ROM is proprietary and not redistributed;
  cartridge-streamed LPC speech synthesizes audio, while built-in phrase indices hold `LRQ` busy
  for the expected duration and output silence.
- **ECS and JLP flash:** Entertainment Computer System hardware and modern JLP flash save
  cartridges are deferred to stage 2.
