# Hand controllers

Implemented in `crates/ivemu-core/src/input.rs`. Each Intellivision hand controller connects to an
8-bit I/O port on the AY-3-8914 PSG (`$01FF` Port A = Left / Player 1, `$01FE` Port B = Right /
Player 2). All switches are active-low (`$FF` when idle); pressing multiple switches simultaneously
produces the bitwise AND of their codes.

## Hardware bit encodings

- **16-direction control disc (bits `4..0`):** encodes 16 compass directions (N, NNE, NE, ...,
  NNW) in a Gray-like 5-bit code where every adjacent direction pair differs by at most 1 bit
  (verified by unit test in `input.rs`).
- **Three side action buttons (bits `7..5`):**
  - Top action button: pulls bits 7 and 5 low (`$5F`).
  - Bottom-left action button: pulls bits 7 and 6 low (`$3F`).
  - Bottom-right action button: pulls bits 6 and 5 low (`$9F`).
- **12-key keypad (`1..9`, `Clear`, `0`, `Enter`):** each key pulls a unique row + column pair of
  bits low across bits `7..0`:

| Key | `1` | `2` | `3` | `4` | `5` | `6` | `7` | `8` | `9` | `Clear` | `0` | `Enter` |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| Active-low byte | `$7E` | `$7D` | `$7B` | `$BE` | `$BD` | `$BB` | `$DE` | `$DD` | `$DB` | `$EE` | `$ED` | `$EB` |

## Step-by-step walkthrough: analog disc + keypad read

1. At the start of a frame in `apps/ivemu`, `Game::controller_from` checks whether the player's
   `L2` on-screen keypad overlay is open. If closed, it converts the left analog stick into one of
   16 compass sectors (`Disc::from_analog`), falling back to 8-way D-pad (`Disc::from_dpad`) when
   centered, and merges keyboard/gamepad keypad bits.
2. If **Swap Controllers (P1 <-> P2)** is enabled, `Game::step` swaps `left` and `right` before
   calling `Console::run_frame`.
3. `Bus` latches the active-low 8-bit encodings onto `forge-ym2149` Port A (`$01FF`) and Port B
   (`$01FE`). When the game (or EXEC `$14F1`/`$152F`) reads `$01FF`/`$01FE`, `forge-ym2149` returns
   the latched byte whenever that port is configured as an input in mixer register `$01F8`.

## Front-end mapping

Full keyboard, gamepad, analog stick, and `L2`-held 3x4 keypad overlay mappings are documented in
[Using ivemu](../using.md#controls).

## Sources

- Public Intellivision hand-controller switch matrix schematics and verification against retail
  cartridges and EXEC input dispatch.

## Known gaps and guesses

- Because Intellivision disc and keypad switches share overlapping port bits, pressing disc and
  keypad inputs simultaneously on the same controller behaves as a hardware bitwise AND (just as
  on real controllers, where games debounce transitions).
