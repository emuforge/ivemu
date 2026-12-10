# Built-in EXEC replacement

The Intellivision Executive ROM (`$1000` to `$1FFF`, 4096 x 10-bit words) initializes the console,
provides the `$1004` hardware interrupt wrapper, parses cartridge headers, displays a title screen,
and offers a library of utility, object-motion, process-scheduling, and sound subroutines. Because
Mattel's EXEC is proprietary, ivemu ships a clean-room open-source replacement in
`crates/ivemu-core/src/exec.rs`, `exec_sound.rs`, and `bus.rs`.

## Architecture

- **Native CP1610 ISR wrapper (`$1004` to `$101D`):** real CP1610 machine code in the built-in EXEC
  ROM saves `R0` to `R5` and status flags onto `R6`, loads `R5 = $1014`, and jumps indirectly
  through the bidecle ISR vector at `$0100/$0101`. `$1014` to `$101D` restores flags and `R5` to
  `R0`, runs `EIS`, and returns via `PULR R7`.
- **Trapped EXEC entry points:** when our built-in EXEC is active (`builtin_exec = true`), defined
  EXEC addresses are handled in Rust before stepping the CPU; internal trampolines (`$1FE0` to
  `$1FF0`), synchronous callback return (`$1FF2`: `PULR R7`), and native register-restore epilogues
  (`$1FF4` to `$1FFF`: `PULR R4..R1; PULR R7`) live at `$1FE0` to `$1FFF` so they never collide with
  EXEC subroutine entries.
- **Main-context dispatch:** title exit (`$1FE8`) and `$5002` / `$035D` callback dispatch (`$1FEC`)
  run in main context rather than rewriting ISR stack frames, so cartridges with custom VBlank ISRs
  calling `$1126` or `$1127` never corrupt their return stacks.

## Scratchpad and System RAM layout

State is kept directly in Intellivision Scratchpad (`$0100` to `$01EF`) and System RAM (`$02F0` to
`$035F`) so cartridges and EXEC routines observe the same memory layout:

- `$0100/$0101`: VBlank ISR bidecle vector
- `$0102`: EXEC 20 Hz sub-frame divider / flags
- `$011A`: active/collision MOB bitmask (`$16CF` sets bit, `$16D5` clears bit)
- `$011D`: inactivity / debounce counter (decremented by `$14F1`)
- `$011F/$0120`, `$0123/$0124`: debounced and pending hand-controller state shadows
- `$0125` to `$0134`: 8 periodic `$5002` process slots `[countdown, status]` (`$80` = disabled)
- `$013B` to `$0142`: per-MOB homing speed (`$19A8`/`$19AD`)
- `$0143/$0144`: slot-0 one-shot timer callback / resume PC (`$1A5E`/`$1A61`/`$1A62`)
- `$0145`: SFX active flag; `$0146`: sound priority (`0` = idle); `$0148`: startup / note countdown;
  `$0149`: sound mode (`0` = idle, `$02`/`$06`/`$08`/`$0A` = music, `$0C` = SFX); `$014A`: SFX wait
  countdown; `$014B` to `$0154`: tone sweep / vibrato / noise sweep deltas; `$0159`: caller `R0`
  parameter
- `$031D` to `$035C`: 8 x 8-word EXEC MOB records (`+0` attributes, `+1` descriptor ptr, `+2` X 8.8,
  `+3` Y 8.8, `+4` packed velocity `(vx_i8 << 8) | vy_i8`, `+6` homing step count, `+7` homing
  target)
- `$035D`: hand-controller callback table pointer `[disc, keypad, action]`
- `$035E`: 16-bit EXEC RNG state
- `$035F`: 16-bit active sound/music script pointer

## Boot lifecycle, `$5008` GRAM builder, and MOB attributes

1. Clears scratchpad RAM, system RAM, and GRAM; initializes `$02F0 = $5000`, `R6 = $02F1`, and
   installs the default EXEC VBlank ISR (`$1026`) at `$0100/$0101`.
2. Checks early direct-boot hooks at `$4800` and `$7000` (the latter requiring `DIS` = `$0003`
   followed by a non-`$0003` opcode).
3. Parses the `$5000` to `$5013` cartridge header (also re-entrant via `$1041` using `$02F0`),
   applying `$500D` border extension (`$0032`), `$500E` display mode (`0` = Color Stack, non-zero =
   FG/BG), `$500F` to `$5012` Color Stack entries, and `$5013` border color (`$002C`).
4. If `$500C` bit 7 is set, enters the code after the NUL-terminated title string with
   `POST_TITLE_HOOK_RETURN` (`$1FE0`) in `R5` and on the stack: returning to `$1FE0` enters our
   clean built-in title screen (preserving custom BACKTAB artwork), while returning to `$1FE1` to
   `$1FE6` (e.g. `ADDI #3, R5; JR R5`) skips the title screen and launches `$5004` (`MAIN`).
5. Entering `RunningGame` executes the `$5008` GRAM card-builder table (also callable at runtime via
   `$1F35`), decoding 1-word and 2-word (`cmd & 1`) entries: 6-bit card index `(cmd >> 1) & 0x3F`,
   bitwise invert (`cmd & 0x0080`), Y-flip (`0x0100`), X-flip (`0x0200`), repeat count
   `1 + ((ext >> 7) & 7)`, 90-degree clockwise rotation (`ext & 0x0008`), GROM banks 0 to 3
   (`ext & 0x0010`, bank `(ext >> 5) & 3`), already-built GRAM (`ext & 0x0040`), and cartridge
   `$5006` bitmap pool (`bg_pic_base`).
6. During VBlank (`$1026` / `$1126` / `$1127` / `$114E` / `$1150` / `$1154`), EXEC maps each active
   MOB record `$031D + m*8` onto fixed double-resolution GRAM card `62 - m*2` (`62, 60, ..., 48`)
   and translates EXEC `[base+0]` attribute bits into STIC registers: bit 13 (`XSIZE`), bit 12
   (`VIS`), bit 11 (`INTR`), bit 10 (`YFLIP`), bit 9 (`XFLIP`), bit 8 (`YSIZE4`), bit 7 (`YSIZE2`),
   bit 6 (`YRES`), bit 4 (`FG[3]`), and bits 2..0 (`FG[2:0]`). On each 20 Hz tick, EXEC steps
   15-bit `$5002` process countdowns in `$0125` to `$0134` (reloading both low period and word 3
   status on expiry so `word 3` bit 7 entries auto-suspend as one-shots), decrements object
   `[base+6]` step/timer countdowns (invoking any ROM descriptor completion callback at `desc + 2`),
   and dispatches STIC hardware collision latches (`$0018` to `$001F`) against descriptor rule
   tables at `desc + 6`.

## Implemented EXEC routines

All contracts below were verified by boundary comparison (`ivemu-dev compare` and `fw-sweep` with
`forge-firmware`) against a dump of the developer's own 8 KB base Intellivision Executive ROM
(`SHA-1 5a65b922b562cb1f57dab51b73151283f0e20c7a`), watching only registers, RAM, and STIC/PSG I/O
at entry and return without reading or copying any ROM bytes.

| Address | Behavior |
|---|---|
| `$1041` | Re-parse header pointed to by `$02F0` and boot it |
| `$106C` | Skip title screen, clear MOBs, and launch `$5004` (`MAIN`) directly |
| `$108F` | Enable interrupts and enter EXEC main loop (`$1FEC`) |
| `$1126`, `$1127`, `$114E`, `$1150` | EXEC VBlank routine (`$1126` via `JR R5`; `$1127`/`$114E`/`$1150` tail-jumps via `PULR R7`) |
| `$1154` | Copy active EXEC MOB records to STIC `$0000` to `$001F` (`R1=2` -> 0..3, `R1=1` -> 4..7) and clear collision latches |
| `$11FA`, `$17D5` | Per-frame EXEC MOB/STIC sync called from custom game loops |
| `$141C` | Activate/recompute EXEC object `R0 & 7` (marks `[base+5]` bit 15 when non-zero) |
| `$1937` | EXEC keypad callback helper (`JR R5`) |
| `$1477` | Scaled velocity step: `delta = (R0 as i16) >> 5; R1 += delta; R0 = delta` |
| `$14F1`, `$152F` | Hand-controller scanner, `$011F/$0120` debounce, and synchronous `$035D` callback dispatch (returning via `$1FF2` `PULR R7`) |
| `$1607`, `$160A` | Built-in short click/tick sound effect (`$160E`, priority `$80`, envelope-decayed) |
| `$1628`, `$1629`, `$1637`, `$163D` | 2x polar-to-Cartesian `(speed, dir16) -> (vx << 8) | vy` (`R1 = vy & $FF`, diagonal coeff `180`, symmetric rounding) |
| `$1668`, `$1669`, `$166A` | Sign-extend low byte (`$1668`) or high byte (`$1669`/`$166A`) of `R0` to 16 bits |
| `$1670` | Clamp signed `R0` to two inline `[lo, hi]` words at `[R5..R5+1]` |
| `$167D`, `$169E` | Pseudo-random integer generators synced with `$035E` (`R0` bits / `0..R0`) |
| `$16B2`, `$16B4` | Copy one (`$16B2`) or `R0` (`$16B4`) 8-word EXEC MOB records into `$031D` to `$035C` |
| `$16CF`, `$16D5` | Set / clear bit `R0 & 7` in scratchpad `$011A` |
| `$16DB`, `$16E6` | Clear / set 16-bit bit `R0 & 15` at inline address `[R5++]` |
| `$16F7` | Object-in-box tolerance check (`R1` obj vs `R2` target, `R4` radius -> Carry) |
| `$1730` to `$1742` | Memory copy (`COPYMEM`), clear (`CLRMEM`, preserving `R1`), and fill (`FILLMEM`) |
| `$1745` | Bitmask `R0 = 1 << (R0 & 15)` |
| `$174F`, `$1757`, `$1758` | Pack `(R0, R1) -> R0` and unpack signed bytes `R0 -> (R0, R1)` (`$1758` tail-call via `PULR R7`) |
| `$1760`, `$1766`, `$176C`, `$1772`, `$1777`, `$17A3` | EXEC MOB helpers: descriptor, index, pointer, `(X, Y)` read, and distance |
| `$1784`, `$178C` | Squared Euclidean distance `dx^2 + dy^2` |
| `$17AE`, `$17B3`, `$17B4` | Deactivate single MOB (`[R1+1] = 0`) or all 8 MOBs |
| `$17C0`, `$17C1` | Coroutine register-save prologues (`R0..R4` / `R1..R4`) with native CP1610 restore epilogue |
| `$17FE`, `$181E`, `$1831`, `$1838`, `$1844` | Live 15-bit `$5002` process table management backed by `$0125` to `$0134` (init, start, countdown, stop, resume, and word-3 one-shot reload on expiry) |
| `$1867`, `$186C`, `$1871`, `$187B` | Print NUL-terminated ASCII string from `R1` or inline `R5` to BACKTAB `R4` preserving all FG/BG attribute bits |
| `$189E`, `$189F`, `$18AD`, `$18C5`, `$18C6` | Print unsigned decimal `R0` in `R1` digits at BACKTAB `R4` (left/right, zero/space padded, preserving `R4`) |
| `$18FF`, `$1910` | Keypad digit entry with BACKTAB echo |
| `$198D`, `$1992` | Convert between EXEC object index `0..7` (`R0`) and record base `$031D + idx*8` (`R1`) |
| `$19A1`, `$19A3`, `$19A8`, `$19AD` | Homing velocity calculation (`isqrt` + signed half-divisor rounded division), step countdown `[+6]`, target `[+7]`, speed `$013B+idx` |
| `$1A2F` | 16-direction compass angle from signed `(R0, R1)` using `1/4` and `3/4` slope thresholds (`(0, 0) -> 1`) |
| `$1A5E`, `$1A61`, `$1A62` | Slot-0 one-shot timer (`$1A5E`) and blocking EXEC sleep (`$1A61` inline / `$1A62` `R0`) via `$0143/$0144` |
| `$1A76` | Set sound priority `$0146 = R3 & $FF`, returning via `JR R4` |
| `$1A83` | Silence PSG `$01F0` to `$01FD` (mixer `$38`) without clearing `$0146`/`$0149`/`$014A` (`R4 = $01FE`, `R5 = 0`) |
| `$1AAD`, `$1ABD` | Per-frame EXEC sound pre-tick and sound/music sequencer update (`exec_sound.rs`: `$0147` tempo, rests, extended-duration `0x3F` prefixes, staccato gaps, mode-`$02` 3-channel unison, mode-`$0A` decay envelope, and SFX opcodes `0x0`/`0x1`/`0x3`/`0x4`/`0x5`/`0x7`/`0x8`/`0x9`/`0xB`/`0xC`/`0xD`/`0xF`) |
| `$1AF4` | Read next EXEC music note word from `[$035F]`, advance `$035F`, and return 12-bit PSG period in `R0` and scaled duration in `R2` |
| `$1B27`, `$1B5D`, `$1B95` | Start EXEC 12-TET music sequence at `R5` (modes `$02`, `$06`, `$0A`, returning via `PULR R7`) |
| `$1BBB`, `$1BBE`, `$1BBF` | Start EXEC mode-`$0C` SFX bytecode script (priority `$80`, inline `[R5]`, or `R3`, returning via `PULR R7`) |
| `$1DDB`, `$1DDC`, `$1DDF` | Square `|R0|^2`, multiply `R0 * R1 -> R2`, and multiply-accumulate `R2 += R0 * R1` with `PULR R3` |
| `$1DF8`, `$1DFB` | Signed 16-bit divide `R1 / R2 -> R0` (`$1DF8` with half-divisor rounding) |
| `$1E23` | Integer square root `R2 = isqrt(R1)` |
| `$1EB4`, `$1EBD`, `$1EC4`, `$1ED5`, `$1F1B`, `$1F1D` | Built-in EXEC SFX routines (low buzz, 3-chord decaying chime, short beep, 3-channel warble ring) |
| `$1F35` | Runtime `$5008`-format GRAM card-builder (`JSRD R4, $1F35`, returning via `JR R4`) |

## Remaining gaps

- Multi-digit blocking keypad number entry (`$18FF` -> `$194C` / `$1951` interactive state machine)
  remains synchronous rather than interrupt-driven.
- Linked child MOB offset tracking (such as two-color overlaid sprites in Popeye) and automatic
  EXEC MOB-to-MOB/border collision callback dispatch (`$12AE` / `$170F`) remain to be expanded.
- Advanced SFX bytecode loop/sweep registers (`$0155` to `$015C`) used by a few late titles (e.g.
  Hover Force, Royal Dealer) can be refined further.
