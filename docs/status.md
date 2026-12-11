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
| Hand controllers | Two 16-direction Gray-code discs (with analog left-stick 16-way support), 3 side action buttons, and 12-key keypads wired to AY-3-8914 I/O ports (`$01FF` left, `$01FE` right), plus an `L2`/`LT` on-screen 3x4 gamepad keypad overlay ([Hand controllers](hw/input.md)) |
| Cartridges | `.int`, `.bin` (+ `.cfg`), `.rom` (Intellicart/CC3), and `.zip`; structural PCB layout inference for 4K–24K+ layouts, Intellicart `$0040–$005F` banking, Mattel/ECS `$xFFF` page flipping, and `$8800–$8FFF` / `$D000–$D3FF` 8-bit cart RAM ([Cartridges](hw/cartridges.md)) |
| Built-in EXEC | Open-source replacement in `crates/ivemu-core/src/exec.rs`, `exec_sound.rs`, and `bus.rs`: native CP1610 ISR wrapper (`$1004` to `$101D`), `$4800`/`$7000` direct boot, `$5000` to `$501B` header parsing (including per-MOB GRAM offset tables), `$500C` bit-7 post-title hooks (`JR R5` and `PULR R7`/`PULR R5` skip-title stack convention), `$1041`/`$106C` secondary header boot with prior MOB cleanup, `$5008`/`$1F35` GRAM builder (GROM banks, procedural 4x4/chain-code modes, invert, flips, rot90), `$0102` 20 Hz divider, live 15-bit `$5002` process scheduler with word-3 one-shot reload and `$17D5`/`$11FA` loop drainers, 8-object MOB motion/animation/timer/collision engine (`$011A` linked MOBs, `$031B` current object pointer, `[base + 5]` 6-bit animation accumulator, `[base + 6]` countdowns, 20 Hz `desc + 0` border, `desc + 6` bit-0 background, and MOB-to-MOB collision callbacks, `$141C`), synchronous `$14F1`/`$14F2`/`$1523`/`$152F` input dispatch, mode-`$0C` SFX bytecode (including `0x077` native CP1610 callbacks) and 12-TET music sequencer, and boundary-verified math/print/object routines ([EXEC](hw/exec.md)). No proprietary BIOS dump is needed |
| Intellivoice | SPB640 64-entry FIFO (`$0081`) and SP0256-012 LPC-12 vocal tract synthesizer (`$0080`) for cartridge-streamed speech; built-in proprietary RESROM phrase commands (1–63) maintain accurate LRQ busy timing while outputting silence ([Intellivoice](hw/ivoice.md)) |
| ECS | Entertainment Computer System (2 KB RAM, second AY-3-8917 PSG, keyboard, ECS EXEC-BASIC) is deferred to stage 2 |
| Regions | NTSC (59.92 Hz, 14,934 cycles/frame) and PAL (50.00 Hz, 19,968 cycles/frame) |
| Savestates | Full console state in forge's `forge-state` (`IVEM` v2), verified deterministic by `ivemu-lab steady` and `ivemu-dev reload` |

## The app

The standalone app is forge's `forge-app` with ivemu's core: window, fullscreen, sound, gamepads,
keyboard, menu overlay, ten savestate slots, fast forward, screenshots, and button mapping are
forge's ([cores and front ends](https://github.com/emuforge/harness/blob/main/guides/frontends.md)).
It opens `.int`, `.bin`, `.rom`, and `.zip` files. Its settings include **Region** (`Auto`, `NTSC`,
`PAL`) and **Intellivoice** (`On`, `Off`). Holding `L2` (left analog trigger on a modern gamepad, or
`Q` on keyboard) opens an on-screen 3x4 keypad overlay controlled with the D-pad/left stick and
South (`A`/`Cross`), shared across desktop, Android, libretro, and WebAssembly.

- `apps/ivemu-libretro` provides the libretro core through forge's adapter.
- `apps/ivemu-wasm` provides the WebAssembly core through forge's adapter.
- `apps/ivemu-lab` provides the compatibility lab (`list`, `steady`, `sweep`, `pack`) with 140
  retail releases in `games.tsv`.
- `apps/ivemu-dev` provides headless inspection (including `--backtab`, `--script`, `--trace-play`,
  and `--shot`), EXEC call surveys, savestate roundtrip checks, stepped execution verification, and
  `--features firmware` boundary comparison (`identify-firmware`, `compare`, `fw-sweep` with PSG
  audio fingerprinting, `fw-diff`, `fw-grom`, `fw-snap`).
- The desktop app has not yet had a full scripted UI run
  ([how](https://github.com/emuforge/harness/blob/main/guides/playbooks/test-app.md)), and the
  libretro and WebAssembly cores have not yet been tested inside external front ends.

## Commandments not kept yet

[What every core has to have](https://github.com/emuforge/harness/blob/main/guides/commandments.md),
and what is missing here. Take a row out when a test shows that it is kept.

| | Missing |
|---|---|
| 1, 2 | the C API is not built yet; `--core`, libretro, and WebAssembly have not been tried in external front ends |
| 3 | ECS hardware is deferred to stage 2; proprietary Intellivoice RESROM phrases are silent; Mattel's EXEC interrupt-driven multi-digit keypad entry (`$18FF`/`$194C`/`$1951`) uses a single-digit prompt shortcut |
| 4 | button mapping is forge-app's; gamepad play and the `L2`/`LT` keypad overlay have been exercised on a physical controller, while full scripted UI runs are still pending |
| 5 | rewind, which forge does not have yet |
| 6 | a test does not yet snapshot the exact serialized byte layout of every savestate section version |
| 7 | determinism is checked by `ivemu-lab steady` on real games, but not yet enforced across a library-wide CI suite |
| 8 | no automated TAS movie benchmark yet |
| 9 | no tagged stable release binary has been published yet |

## Known gaps and guesses

Each guess is marked in the code with what it rests on.

- **No hardware debug interface:** ivemu has not yet been measured on a physical Intellivision with
  a logic analyzer or bus probe.
- **EXEC game engine coverage:** boundary-compared against a developer's own 8 KB base EXEC dump
  using `forge-firmware`. Remaining gaps include interrupt-driven multi-digit keypad entry
  (`$194C`/`$1951`), `$143F` (Sharp Shot), and advanced SFX loop/sweep registers (`$0155` to `$015C`).
- **STIC cycle timing:** VBlank Period 1 (`2,900` cycles NTSC for STIC registers), VBlank Period 2
  (`3,791` cycles for GRAM/GROM and `SR1`), and active display (`11,143` cycles) are modeled at
  window boundaries rather than exact per-scanline BUSRQ cycle stealing.
- **Original GROM cards 96–255:** drawn from scratch by documented geometric/sprite role; titles
  that rely on exact Mattel artwork in upper GROM cards may show visual differences.
- **Intellivoice RESROM:** Mattel's built-in 2 KB phrase ROM is proprietary and not redistributed;
  cartridge-streamed LPC speech synthesizes audio, while built-in phrase indices hold LRQ busy for
  the expected duration and output silence.
