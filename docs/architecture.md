# Architecture

ivemu emulates the Mattel Intellivision in a deterministic, frame-stepped pure-Rust workspace
(`crates/iv-cp1610` and `crates/ivemu-core`) paired with `forge-ym2149` and shared `forge` app
adapters. Neither core crate uses threads, host clocks, files, or `unsafe` code.

## Crates and apps

| Layer | Crate / App | Owns |
|---|---|---|
| Shared chips (`forge`) | `forge-ym2149` | GI/Yamaha PSG crate configured as `Chip::Ay38914` (shuffled Intellivision register map, 16-step envelope, GI DAC, controller I/O ports A/B) |
| Core CPU | `crates/iv-cp1610` | `#![forbid(unsafe_code)]`; standalone General Instrument CP1610 16-bit CPU (10-bit opcodes, `SDBD`, auto-increment `R4..R7`, stack `R6`, interruptibility, `Bus` trait, `Stateful`) |
| Core machine | `crates/ivemu-core` | `#![forbid(unsafe_code)]`; `Console`, `Bus`, `Stic`, `Cartridge`, `ExecState` + `exec_sound`, `Intellivoice`, `Input`, original 256-card `grom`, `palette`, `IVEM` v2 savestates, and `lab::identify` |
| Standalone app | `apps/ivemu` | `forge-app` wrapper: region auto-detection, 16-way analog disc, live P1/P2 swap, `L2`-held 3x4 keypad overlay (`forge-keypad`), default-built extras (`palettes` + `.pal` files, `overscan`, `audio_filter`) |
| Core library | `apps/ivemu-libretro` | Dual-export `cdylib` (`forge-libretro` + `forge-c` v0.2 ABI) over `ivemu::CORE` with Intellivision controller assets |
| WebAssembly | `apps/ivemu-wasm` | Zero-import `wasm32-unknown-unknown` core via `forge-wasm` over `ivemu::CORE` |
| Compatibility lab | `apps/ivemu-lab` | Unattended sweeps, `steady` determinism checks, and compatibility batch packing via `forge-sweep` |
| Developer CLI | `apps/ivemu-dev` | `inspect`, `reload`, `verify`, `core`, `survey`, plus opt-in `--features firmware` (`identify-firmware`, `compare`, `fw-sweep`, `fw-diff`, `fw-grom`, `fw-snap`) |

## Clocks and timing

The CP1610 CPU leads every frame (`crates/ivemu-core/src/lib.rs` and `bus.rs`):

| Domain | NTSC | PAL | Notes |
|---|---|---|---|
| CP1610 CPU clock | 894,886.25 Hz | 1,000,000 Hz | 1:1 with AY-3-8914 PSG |
| Frame period | 14,934 cycles (~59.9227 Hz) | 19,968 cycles (~50.0801 Hz) | Integer cycles per frame |
| VBlank Period 1 (STIC regs) | Cycles `0..2,900` | Cycles `0..2,900` | STIC registers unlocked when display enabled |
| VBlank Period 2 (GRAM/GROM) | Cycles `0..3,796` | Cycles `0..3,796` | GRAM/GROM unlocked; `end_vblank()` latches STIC at cycle `3,796` |
| Active display | Cycles `3,796..14,934` | Cycles `3,796..19,968` | STIC/GRAM/GROM locked out unless display is blanked |
| Audio output | 48,000 Hz stereo `i16` | 48,000 Hz stereo `i16` | Fixed-point fractional accumulator mixing PSG + Intellivoice |

## Subsystem interactions

| Pair | Interface | Who can hold up whom / gating |
|---|---|---|
| CP1610 <-> Built-in EXEC | Trap dispatch in `Bus::try_exec_trap()` when `builtin_exec` is active and `PC` enters `$1000..$1FFF` | EXEC trap runs synchronously in Rust and returns its CP1610 cycle cost; native CP1610 ISR wrapper at `$1004..$101D` executes on the CPU |
| CP1610 <-> STIC (AY-3-8900) | Registers `$0000..$003F`, BACKTAB `$0200..$02EF`, GROM `$3000..$37FF`, GRAM `$3800..$39FF` | STIC raises `INTRM` at VBlank start; CPU acknowledges on taking `$1004`. Active display locks STIC/GROM/GRAM out unless `$0020` was not written during the prior VBlank |
| CP1610 <-> AY-3-8914 PSG | `$01F0..$01FF` (low 8 bits); ports A (`$01FF`) and B (`$01FE`) read hand controllers | Clocked 1:1 with CP1610 cycles in `Bus::step_peripherals` |
| CP1610 <-> Intellivoice | `$0080` (SP0256 speech/LRQ) and `$0081` (SPB640 64-entry FIFO) | No CPU stall; games poll bit 15 (`LRQ`) on `$0080` and FIFO full/empty bits on `$0081` |
| CP1610 <-> Cartridge | `$4800..$FFFF` ROM/RAM, `$0040..$005F` Intellicart bank regs, `$xFFF` Mattel/ECS page flips | Immediate bus access; optional 8-bit cart RAM at `$8800..$8FFF` or `$D000..$D3FF` |

## Memory map summary

| Address range | Width | Target |
|---|---|---|
| `$0000..$003F` | 14-bit | STIC (AY-3-8900) registers |
| `$0040..$005F` | 16-bit | Intellicart bank-switching registers (write-only when enabled) |
| `$0080..$0081` | 16-bit | Intellivoice (SP0256 `$0080`, SPB640 FIFO `$0081`) |
| `$0100..$01EF` | 8-bit | Scratchpad RAM (240 bytes; EXEC variables, ISR vector at `$0100/$0101`) |
| `$01F0..$01FF` | 8-bit | AY-3-8914 PSG registers and controller I/O ports (`$01FE` right, `$01FF` left) |
| `$0200..$035F` | 16-bit | System RAM (352 words: `$0200..$02EF` 20x12 BACKTAB, `$02F0..$035F` stack & EXEC RAM) |
| `$1000..$1FFF` | 10-bit | Built-in EXEC ROM (native CP1610 ISR wrapper + trapped Rust routines) |
| `$3000..$37FF` | 8-bit | Original 256-card 8x8 GROM (2 KB) |
| `$3800..$39FF` | 8-bit | Writable 64-card 8x8 GRAM (512 B, mirrored to `$3FFF`) |
| `$4800..$FFFF` | 10..16-bit | Cartridge ROM and optional 8-bit cart RAM (`$8800..$8FFF`, `$D000..$D3FF`) |

## Order of a frame and what runs late

1. Latch both players' hand controller states onto AY-3-8914 ports A (`$01FF`) and B (`$01FE`).
2. `Stic::start_vblank()` asserts `INTRM` and clears the per-frame `$0020` display-enable latch.
3. Step the CP1610 through VBlank (`0..3,796`), checking `Bus::try_exec_trap()` before each
   instruction and stepping `Bus::step_peripherals(cycles)` (AY-3-8914 + Intellivoice + 48 kHz
   audio accumulator) after each instruction.
4. At cycle `3,796`, `Stic::end_vblank()` snapshots STIC registers and display-enable state for
   active display.
5. Step the CP1610 and peripherals through active display (`3,796..cycles_per_frame`).
6. **What runs late:** `Bus::render_stic_frame()` renders the full `352x224` RGBA8 picture once at
   the end of the frame from the latched VBlank STIC registers, BACKTAB, GROM, and GRAM, and
   updates collision registers `$0018..$001F` so they are ready for the next VBlank ISR. Because
   hardware locks STIC registers and GRAM out during active display, games cannot observe
   mid-frame raster state while display is active.

## Step-by-step walkthrough: VBlank ISR, EXEC 20 Hz scheduler, and STIC render

1. At cycle `0`, `Stic::start_vblank()` raises `INTRM`. On the next interruptible CP1610
   instruction with `I = 1`, `Cp1610` pushes `R7` onto `R6`, clears `I`, and jumps to `$1004`.
2. Our native CP1610 ISR wrapper at `$1004..$101D` saves registers and dispatches to the game's
   custom ISR vector at `$0100/$0101` (or to our built-in EXEC VBlank handler).
3. Inside VBlank, the game (or EXEC) writes `$0020` (Display Enable), updates STIC MOB registers
   and GRAM, steps the `$0102` 20 Hz divider (advancing the 15-bit `$5002` process table, 8-object
   MOB motion/animation/collision callbacks, and 12-TET music/SFX bytecode), and returns via
   `$1014` (`EIS; PULR R7`).
4. At cycle `3,796`, `Stic::end_vblank()` latches STIC state for the active scan; at end of frame,
   `render_stic_frame()` composites BACKTAB + 8 MOBs and writes collision bits into `$0018..$001F`
   for the next VBlank to inspect.

## Savestates

Full `forge-state` envelope details and the ordered `IVEM` v2 section layout are documented in
[Savestates](savestates.md).
