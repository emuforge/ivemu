# Architecture

How ivemu is put together, and how its parts run and talk to each other.

## The parts

| Crate / App | Role |
|---|---|
| `crates/iv-cp1610` | Standalone General Instrument CP1610 16-bit CPU (10-bit opcodes, `SDBD`, interruptibility, `Bus` trait, `Stateful`) |
| `crates/ivemu-core` | Full Intellivision console (`Console`, `Bus`, `Stic`, `Cartridge`, `ExecState`, `Intellivoice`, `Input`, `grom`, `palette`, `lab`) |
| `forge-ym2149` (in `emuforge/forge`) | Shared GI/Yamaha PSG crate, using `Chip::Ay38914` for Intellivision sound and controller I/O ports |
| `apps/ivemu` | Standalone desktop + Android app via `forge-app`, exposing `ivemu::CORE` |
| `apps/ivemu-libretro` | Libretro core via `forge-libretro` |
| `apps/ivemu-wasm` | WebAssembly core via `forge-wasm` |
| `apps/ivemu-lab` | Compatibility lab via `forge-sweep` (`games.tsv`, `sweep`, `steady`, `pack`) |
| `apps/ivemu-dev` | Headless dev tool (`survey`, `inspect`, `run`, `reload`, `verify`, `core`, and `--features firmware`) |

## Time

The CP1610 CPU leads each frame (`crates/ivemu-core/src/lib.rs` and `bus.rs`):

- **NTSC:** 894,886.25 Hz CPU clock, 14,934 cycles per frame (59.9227 Hz):
  - VBlank window: cycles `0..3,796` (`SR1` / `INTRM` asserted at cycle 0).
  - Active display: cycles `3,796..14,934`.
- **PAL:** 1,000,000 Hz CPU clock, 19,968 cycles per frame (50.0801 Hz):
  - VBlank window: cycles `0..3,796`.
  - Active display: cycles `3,796..19,968`.

At the start of each frame:

1. Hand controller inputs are latched onto AY-3-8914 I/O ports A (`$01FF`, left) and B (`$01FE`, right).
2. `Stic::start_vblank()` asserts `INTRM` and clears the per-frame `$0020` display-enable latch.
3. The CP1610 runs instruction by instruction through the VBlank window. Before each step, if our
   built-in EXEC is active and `PC` hits a trapped EXEC entry point, `Bus::try_exec_trap()` executes
   the routine and returns its cycle cost.
4. At cycle `3,796`, `Stic::end_vblank()` latches STIC registers and display-enable state for the
   active display period.
5. The CP1610 runs through the active display period.
6. After every CPU step, `Bus::step_peripherals(cycles)` advances the AY-3-8914 PSG (1:1 CPU clock),
   steps the Intellivoice SP0256/SPB640 FIFO and LPC synthesizer, and accumulates 48 kHz stereo
   audio samples via a fixed-point fractional accumulator.
7. At the end of the frame, `Bus::render_stic_frame()` renders the `352×224` RGBA8 framebuffer from
   the latched STIC registers, BACKTAB (`$0200–$02EF`), GROM, and GRAM, updating the STIC MOB
   collision registers (`$0018–$001F`).

## How they talk

- **CP1610 ↔ STIC:** memory-mapped registers at `$0000–$003F`, BACKTAB in 16-bit System RAM at
  `$0200–$02EF`, GROM at `$3000–$37FF`, and GRAM at `$3800–$39FF`. When active display is enabled,
  STIC registers, GROM, and GRAM are gated to VBlank; when the display is blanked (`$0020` was not
  written during the previous VBlank), CPU access to STIC, GROM, and GRAM is unrestricted. The STIC
  raises `INTRM` at the start of VBlank; the CPU acknowledges it on taking the `$1004` interrupt.
- **CP1610 ↔ AY-3-8914 PSG:** memory-mapped at `$01F0–$01FF` (low 8 bits). Ports A (`$01FF`) and B
  (`$01FE`) read active-low hand controller inputs when configured as inputs in `$01F8`.
- **CP1610 ↔ Intellivoice:** memory-mapped at `$0080` (SP0256 speech/LRQ) and `$0081` (SPB640 FIFO
  status/data).
- **CP1610 ↔ Cartridge:** read/write through `Cartridge`, covering fixed ROM regions, Intellicart
  bank registers (`$0040–$005F`), Mattel/ECS page-flip addresses (`$xFFF`), and 8-bit cart RAM
  (`$8800–$8FFF`).

## What runs late

The STIC renders the full `352×224` frame once at the end of the frame using the register snapshot
latched at the end of VBlank (`cycle 3,796`). Because STIC registers and GRAM are locked out during
active display on real hardware, games cannot modify STIC state mid-frame while display is active.
Collision registers (`$0018–$001F`) are updated during frame rendering so they are ready for the
next VBlank ISR.

## Pictures, sound, and savestates

- **Video:** `352×224` RGBA8 (`16 px` border on all sides around the `320×192` playfield; 2× vertical
  scaling of 8-row cards, matching the STIC's half-card MOB vertical resolution).
- **Audio:** 48,000 Hz interleaved stereo `i16` mixing the AY-3-8914 PSG and Intellivoice SP0256
  output.
- **Savestates:** deterministic binary blobs via `forge-state` (`IVCO` v1), serializing CP1610,
  Cartridge (including bank registers and cart RAM), STIC, AY-3-8914 PSG, Intellivoice, RAM/GRAM,
  EXEC state, input latches, and audio accumulator.
