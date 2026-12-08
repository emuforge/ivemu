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
  defined EXEC addresses are handled in Rust before stepping the CPU; internal trampolines live at
  `$1FE0–$1FF0` so they never collide with real EXEC entry points.

## Boot lifecycle

1. Clears scratchpad RAM, system RAM, and GRAM; initializes `$02F0 = $5000`, `R6 = $02F1`, and
   installs the default EXEC VBlank ISR (`$1026`) at `$0100/$0101`.
2. Checks early direct-boot hooks at `$4800` and `$7000` (the latter requiring `DIS` = `$0003`
   followed by a non-`$0003` opcode).
3. Parses the `$5000` cartridge header (also re-entrant via `$1041` using the pointer in `$02F0`),
   boots in Color Stack mode with the header's border and Color Stack colors.
4. If `$500C` bit 7 is set, enters the code immediately after the NUL-terminated title string with
   `I = true` and `POST_TITLE_HOOK_RETURN` (`$1FE0`) in `R5` and on the stack:
   - Returning to `$1FE0` enters our clean built-in title screen (no console-maker branding).
   - Returning to `$1FE1–$1FE6` (e.g. `ADDI #3, R5; JR R5`) skips the title screen and launches
     `$5004` (`MAIN`) directly.
5. Pressing any button on the title screen launches `$5004` (`MAIN`) with `EXEC_MAIN_LOOP` in `R5`
   and on the stack.

## Implemented EXEC routines

| Address | Behavior |
|---|---|
| `$1041` | Re-parse header pointed to by `$02F0` and boot it |
| `$108F` | Enable interrupts and enter EXEC main loop |
| `$1126` | Default EXEC VBlank routine (`VBL`) |
| `$14F1` | EXEC object/collision tick helper (`JR R5`) |
| `$1668` | Sign-extend low byte of `R0` to 16 bits |
| `$167D`, `$169E` | Pseudo-random integer generators (`R0` bits / `0..R0`) |
| `$16B2`, `$16B4`, `$16CF` | MOB / object table loader into `$031D–$035C` |
| `$1730–$1742` | Memory copy (`COPYMEM`), fill (`FILLMEM`), and clear (`CLRMEM`) |
| `$17C1` | Wait for next VBlank |
| `$1838`, `$1844`, `$1A62` | EXEC timer / process callback registration and cancel |
| `$1867`, `$187B` | Print NUL-terminated ASCII string from `R1` or inline `R5` to BACKTAB `R4` |
| `$189E`, `$18C5` | Print decimal number `R0` (`R1` digits, zero- or space-padded) |
| `$18FF`, `$1910` | Read keypad digit input with BACKTAB echo |
| `$1A83`, `$1AAD`, `$1ABD` | Silence PSG and per-frame EXEC sound hooks (`JR R5`) |
| `$1BBB`, `$1BBE`, `$1BBF` | EXEC sound-effect / music calls returning via `PULR R7` |
| `$1DDC`, `$1DF8`, `$1DFB` | 16-bit multiply (`R0 * R1 -> R2`) and unsigned divide (`R1 / R2`) |
| `$1ED5` | Cheer sound effect stub |
| `$1F35` | EXEC helper invoked via `JSRD R4, $1F35` returning via `JR R4` |

## Gaps

- Built strictly from public hardware documentation and cartridge call-site observations without a
  base 8 KB EXEC dump.
- Full Mattel EXEC object-motion physics, automatic collision dispatch, and built-in music
  sequencer synthesis remain to be expanded in future iterations.
