# Built-in EXEC replacement

The Intellivision Executive ROM (`$1000–$1FFF`, 4096 × 10-bit words) initializes the console,
provides the `$1004` hardware interrupt wrapper, parses cartridge headers, displays a title screen,
and offers a library of utility and game-engine subroutines. Because Mattel's EXEC is proprietary,
ivemu ships a clean-room open-source replacement in `crates/ivemu-core/src/exec.rs` and `bus.rs`.

## Architecture

- **Native CP1610 ISR wrapper (`$1004–$101D`):** real CP1610 machine code in the built-in EXEC ROM
  saves `R0–R5` and status flags onto `R6`, loads `R5 = $1014`, and jumps indirectly through the
  bidecle ISR vector at `$0100/$0101`. `$1014–$101D` restores flags and `R5–R0`, runs `EIS`, and
  returns via `PULR R7`.
- **Trapped EXEC entry points:** when our built-in EXEC is active (`builtin_exec = true`), well-
  defined EXEC addresses are handled in Rust before stepping the CPU; internal trampolines and
  native register-restore epilogues (`PULR R4..R1; PULR R7`) live at `$1FE0–$1FFF` so they never
  collide with real EXEC entry points.

## Boot lifecycle

1. Clears scratchpad RAM, system RAM, and GRAM; initializes `$02F0 = $5000`, `R6 = $02F1`, and
   installs the default EXEC VBlank ISR (`$1026`) at `$0100/$0101`.
2. Checks early direct-boot hooks at `$4800` and `$7000` (the latter requiring `DIS` = `$0003`
   followed by a non-`$0003` opcode).
3. Parses the `$5000` cartridge header (also re-entrant via `$1041` using the pointer in `$02F0`),
   boots in Color Stack mode with the header's border and Color Stack colors.
4. If `$500C` bit 7 is set, enters the code immediately after the NUL-terminated title string with
   `I = true` and `POST_TITLE_HOOK_RETURN` (`$1FE0`) in `R5` and on the stack:
   - Returning to `$1FE0` enters our clean built-in title screen (no console-maker branding),
     preserving any custom BACKTAB title already drawn by the hook.
   - Returning to `$1FE1–$1FE6` (e.g. `ADDI #3, R5; JR R5`) skips the title screen and launches
     `$5004` (`MAIN`) directly.
5. Entering game execution (`RunningGame`) runs the `$5008` GRAM card-builder script against `$5006`
   (`bg_pic_base`), loads the `$5002` periodic 20 Hz process table, and launches `$5004` (`MAIN`).
6. During VBlank (`$1026` / `$1126` / `$1127` / `$114E` / `$1150`), EXEC updates `$031D–$035C`
   8-word MOB records (including `$5000` `mob_pic_base` double-resolution animated GRAM sprites and
   20 Hz packed velocity stepping), dispatches `$035D` hand-controller callbacks (with input value in
   `R0` and player `0`/`1` in `R1`), and runs due `$5002` periodic processes and scheduled timers.

## Implemented EXEC routines

| Address | Behavior |
|---|---|
| `$1041` | Re-parse header pointed to by `$02F0` and boot it |
| `$108F` | Enable interrupts and enter EXEC main loop |
| `$1126`, `$1127`, `$114E`, `$1150` | EXEC VBlank routine (`$1126` via `JR R5`; `$1127`/`$114E`/`$1150` tail-jumps via `PULR R7`) |
| `$11FA`, `$17D5` | Per-frame EXEC MOB/STIC sync called from custom game loops |
| `$141C`, `$14F1`, `$1607`, `$160A`, `$16D5`, `$1937` | EXEC engine/object tick helpers (`JR R5`) |
| `$1629`, `$1A2F` | Polar-to-Cartesian `(speed, dir16) -> (vx, vy)` and inverse 16-direction `atan2` |
| `$1668` | Sign-extend low byte of `R0` to 16 bits |
| `$1670` | Clamp signed `R0` to two inline `[lo, hi]` words at `[R5..R5+1]` |
| `$167D`, `$169E` | Pseudo-random integer generators (`R0` bits / `0..R0`) |
| `$16B2`, `$16B4`, `$16CF` | 8-word-per-object MOB table loader into `$031D–$035C` |
| `$16DB`, `$16E6` | Clear / set bit `(R0 & 7)` at inline address `[R5++]` |
| `$16F7` | Object-in-box tolerance check (`R1` obj vs `R2` target, `R4` radius -> Carry) |
| `$1730–$1742` | Memory copy (`COPYMEM`), clear (`CLRMEM`), and fill (`FILLMEM`) |
| `$1745` | Bitmask `R0 = 1 << (R0 & 15)` |
| `$174F`, `$1757` | Pack `(R0, R1) -> R0` and unpack signed bytes `R0 -> (R0, R1)` |
| `$1760`, `$1766`, `$176C`, `$1772`, `$1777`, `$17A3` | EXEC MOB helpers: descriptor, index, pointer, `(X, Y)` read, and distance |
| `$17B3` | Display/border shadow (`$0106`) sync helper |
| `$17C0`, `$17C1` | Coroutine register-save prologues (`R0..R4` / `R1..R4`) with native CP1610 restore epilogue |
| `$1831`, `$1838`, `$1844`, `$1A62` | EXEC timer / process callback registration |
| `$1867`, `$187B` | Print NUL-terminated ASCII string from `R1` or inline `R5` to BACKTAB `R4` |
| `$189E`, `$189F`, `$18AD`, `$18C5`, `$18C6` | Print decimal number `R0` (`R1` digits, zero- or space-padded; `JSR` and tail-call `J`) |
| `$18FF`, `$1910` | Read keypad digit input with BACKTAB echo |
| `$19A1`, `$19A3`, `$19A8`, `$19AD` | Set/position EXEC MOB coordinates from packed `(X, Y)` in `R2` |
| `$1A61` | Inline 1-word delay/parameter helper |
| `$1A83`, `$1AAD`, `$1ABD` | Silence PSG and per-frame EXEC sound hooks (`JR R5`) |
| `$1B27`, `$1B95`, `$1BBB`, `$1BBE`, `$1BBF` | EXEC sound-effect / music calls with inline data returning via `PULR R7` |
| `$1DDC`, `$1DF8`, `$1DFB` | 16-bit multiply (`R0 * R1 -> R2`) and unsigned divide (`R1 / R2`) |
| `$1EB4`, `$1EBD`, `$1ED5` | Sound effect stubs (`JR R5`) |
| `$1F35` | EXEC helper invoked via `JSRD R4, $1F35` returning via `JR R4` |

## Gaps

- Built strictly from public hardware documentation and cartridge call-site observations without a
  base 8 KB EXEC dump.
- Automatic EXEC MOB-to-MOB/border collision callback dispatch and built-in EXEC music sequencer
  synthesis remain to be expanded in future iterations.
