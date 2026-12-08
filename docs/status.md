# Status

What works today, and what does not. [Roadmap](../ROADMAP.md) says what comes next. What games do
on ivemu is in [its compatibility database](https://emuforge.org/emulators/ivemu/compatibility/),
and not here.

## The console

| Part | State |
|---|---|
| CP1610 CPU | Implemented from scratch in `crates/iv-cp1610`: all 10-bit opcodes, `SDBD` double-byte data prefix, auto-increment R4–R7, stack push/pop, interruptibility tracking, and `INTRM`/`IAK` ([CP1610 CPU](hw/cpu.md)) |
| STIC (AY-3-8900) | `352×224` RGBA8 output (16 px border + `320×192` playfield), Color Stack, Foreground/Background, and Colored Squares modes, 20×12 BACKTAB, 8 MOBs (sizing, flipping, priority, visibility, interaction), pixel-accurate MOB-MOB/MOB-BG/MOB-Border collisions, Delay X/Y, Border Extension, Display Enable (`$0020`) handshake, and blanked-screen GRAM/STIC access ([STIC](hw/stic.md)) |
| GROM and GRAM | Original 256-card 8×8 GROM drawn in Rust (`crates/ivemu-core/src/grom.rs`) plus 64-card writable GRAM (`$3800–$39FF`) |
| Sound (AY-3-8914) | Implemented in forge's `forge-ym2149` (`Chip::Ay38914`): 3 tone channels, noise, 16-step envelope with 6-bit volume/shift encoding, shuffled register map (`R0`–`R15`), period-0 max wrap, and direction-gated I/O ports A/B ([Sound](hw/sound.md)) |
| Hand controllers | Two 16-direction Gray-code discs, 3 side action buttons, and 12-key keypads wired to AY-3-8914 I/O ports (`$01FF` left, `$01FE` right) ([Hand controllers](hw/input.md)) |
| Cartridges | `.int`, `.bin` (+ `.cfg`), `.rom` (Intellicart/CC3), and `.zip`; structural PCB layout inference for 4K–24K+ layouts, Intellicart `$0040–$005F` banking, Mattel/ECS `$xFFF` page flipping, and `$8800–$8FFF` 8-bit cart RAM ([Cartridges](hw/cartridges.md)) |
| Built-in EXEC | Open-source replacement in `crates/ivemu-core/src/exec.rs` and `bus.rs`: native CP1610 ISR wrapper (`$1004–$101D`), `$4800`/`$7000` direct boot, `$5000` header parsing, `$500C` bit-7 post-title hooks (including `ADDI #3, R5` title skip), `$1041` header re-boot, built-in title screen, and core EXEC utility routines ([EXEC](hw/exec.md)). No proprietary BIOS dump is needed |
| Intellivoice | SPB640 64-entry FIFO (`$0081`) and SP0256-012 LPC-12 vocal tract synthesizer (`$0080`) for cartridge-streamed speech; built-in proprietary RESROM phrase commands (1–63) maintain accurate LRQ busy timing while outputting silence ([Intellivoice](hw/ivoice.md)) |
| ECS | Entertainment Computer System (2 KB RAM, second AY-3-8917 PSG, keyboard, ECS EXEC-BASIC) is deferred to stage 2 |
| Regions | NTSC (59.92 Hz, 14,934 cycles/frame) and PAL (50.00 Hz, 19,968 cycles/frame) |
| Savestates | Full console state in forge's `forge-state` (`IVCO` v1), verified deterministic by `ivemu-lab steady` and `ivemu-dev reload` |

## The app

The standalone app is forge's `forge-app` with ivemu's core: window, fullscreen, sound, gamepads,
keyboard, menu overlay, ten savestate slots, fast forward, screenshots, and button mapping are
forge's ([cores and front ends](https://github.com/emuforge/harness/blob/main/guides/frontends.md)).
It opens `.int`, `.bin`, `.rom`, and `.zip` files. Its settings include **Region** (`Auto`, `NTSC`,
`PAL`) and **Intellivoice** (`On`, `Off`).

- `apps/ivemu-libretro` provides the libretro core through forge's adapter.
- `apps/ivemu-wasm` provides the WebAssembly core through forge's adapter.
- `apps/ivemu-lab` provides the compatibility lab (`list`, `steady`, `sweep`, `pack`) with 140
  retail releases in `games.tsv`.
- `apps/ivemu-dev` provides headless inspection, EXEC call surveys, savestate roundtrip checks,
  stepped execution verification, and `--features firmware` identification.
- The desktop app has not yet had a full scripted UI run
  ([how](https://github.com/emuforge/harness/blob/main/guides/playbooks/test-app.md)), and the
  libretro and WebAssembly cores have not yet been tested inside external front ends.

## Commandments not kept yet

[What every core has to have](https://github.com/emuforge/harness/blob/main/guides/commandments.md),
and what is missing here. Take a row out when a test shows that it is kept.

| | Missing |
|---|---|
| 1, 2 | the C API is not built yet; `--core`, libretro, and WebAssembly have not been tried in external front ends |
| 3 | ECS hardware is deferred to stage 2; proprietary Intellivoice RESROM phrases are silent; Mattel's EXEC object/collision/music engine is only partially re-implemented and has not yet been boundary-compared against a base 8 KB EXEC dump |
| 4 | button mapping is forge-app's and has not been checked end-to-end on a physical gamepad |
| 5 | rewind, which forge does not have yet |
| 6 | a test does not yet snapshot the exact serialized byte layout of every savestate section version |
| 7 | determinism is checked by `ivemu-lab steady` on real games, but not yet enforced across a library-wide CI suite |
| 8 | no automated TAS movie benchmark yet |
| 9 | compatibility results have not yet been published to `ivemu-compatibility`, and no release binary has been published yet |

## Known gaps and guesses

Each guess is marked in the code with what it rests on.

- **No hardware debug interface:** ivemu has not yet been measured on a physical Intellivision with
  a logic analyzer or bus probe.
- **No base EXEC dump available during v1:** the developer's BIOS dump was identified as the 24 KB
  ECS EXEC-BASIC ROM rather than the 8 KB base Intellivision EXEC ROM, so the built-in EXEC
  replacement was constructed strictly from public documentation and observed cartridge behavior
  rather than `forge-firmware` boundary comparisons against a base EXEC.
- **EXEC game engine coverage:** cartridges that run their own VBlank ISR and game loop work
  cleanly, and our built-in EXEC implements the `$5008` GRAM card-builder script, `$5002` 20 Hz
  periodic process scheduler, `$035D` hand-controller callback dispatch, `$031D–$035C` 8-object MOB
  rendering/animation/velocity sync, and core EXEC math/utility routines. Automatic EXEC MOB
  collision callback dispatch and built-in EXEC music sequencer synthesis remain to be expanded.
- **STIC cycle timing:** VBlank (`3,796` cycles) and active display (`11,138` cycles NTSC) are
  modeled at the VBlank/active-display boundary rather than exact per-scanline BUSRQ cycle
  stealing.
- **Original GROM cards 96–255:** drawn from scratch by documented geometric/sprite role; titles
  that rely on exact Mattel artwork in upper GROM cards may show visual differences.
- **Intellivoice RESROM:** Mattel's built-in 2 KB phrase ROM is proprietary and not redistributed;
  cartridge-streamed LPC speech synthesizes audio, while built-in phrase indices hold LRQ busy for
  the expected duration and output silence.
