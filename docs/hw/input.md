# Hand controllers

Each Intellivision hand controller connects to an 8-bit I/O port on the AY-3-8914 PSG (`$01FF`
Port A = Left / Player 1, `$01FE` Port B = Right / Player 2). All signals are active-low (`$FF`
when idle); pressing multiple switches pulls the bitwise AND of their codes low.

## Controls

Implemented in `crates/ivemu-core/src/input.rs`:

- **16-direction control disc:** encodes 16 compass directions (N, NNE, NE, ..., NNW) onto bits 0–4
  using a Gray-like code where every adjacent pair of directions differs by at most one bit
  (verified by unit test).
- **Three side action buttons:**
  - Top action button: pulls bits 7 and 5 low (`$5F`).
  - Bottom-left action button: pulls bits 7 and 6 low (`$3F`).
  - Bottom-right action button: pulls bits 6 and 5 low (`$9F`).
- **12-key keypad (`1–9`, `Clear`, `0`, `Enter`):** each key pulls a unique pair of bits low
  (one row bit and one column bit across bits 0–7).

## Front-end mapping

In `apps/ivemu`:

- Left analog stick (`axes[0]`, `-axes[1]`) maps to the full 16-direction disc; D-pad maps to 8
  directions.
- Side action buttons map to `South` / `East` / `West` (keyboard `Z` / `X` / `C`).
- All 12 keypad keys are bound to keyboard keys (`1–9`, `0`, `Backspace` = Clear, `Enter` = Enter)
  and accessible via gamepad bindings in forge-app.

## Sources and gaps

- Bit encodings from public Intellivision controller hardware schematics and verified against
  retail cartridges.
- Physical gamepad end-to-end remapping has not yet been tested on real controller hardware.
