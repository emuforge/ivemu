# Built-in EXEC and GROM replacements

An Intellivision console ships with two proprietary system ROMs:

- **EXEC (Executive ROM, `$1000` to `$1FFF`, 4096 x 10-bit words):** initializes the hardware at
  reset, provides the `$1004` VBlank interrupt wrapper, parses cartridge headers, renders a title
  screen, and acts as a resident 20 Hz / 60 Hz game engine (process scheduler, 8-object MOB motion
  and collision manager, GRAM tile builder, hand-controller debouncer, math/string/number helpers,
  and a PSG music and sound-effect sequencer).
- **GROM (Graphics ROM, `$3000` to `$37FF`, 256 x 8-byte cards):** provides the 96-character ASCII
  font (cards `0` to `95`) and 160 upper geometric, line, slope, corner, and sprite graphic cards
  (cards `96` to `255`) shared by the STIC and the EXEC's `$5008` GRAM builder.

Because Mattel's EXEC and GROM are proprietary, ivemu ships its own open-source replacements in
`crates/ivemu-core/src/exec.rs`, `exec_sound.rs`, `bus.rs`, and `grom.rs`. No proprietary BIOS dump
is needed to play games.

## How the EXEC replacement is structured

Our EXEC replacement combines a small amount of native CP1610 machine code with trapped Rust
handlers so cartridges see the exact CPU stack, interrupt, and RAM conventions they expect:

- **Native CP1610 ISR wrapper (`$1004` to `$101D`):** real CP1610 instructions in the built-in EXEC
  ROM handle hardware VBlank interrupts. At `$1004`, the wrapper saves `R0` to `R5` and the status
  word (`GSWD`) onto stack pointer `R6`, loads `R5 = $1014`, and jumps indirectly through the
  bidecle ISR vector at `$0100/$0101`. When the ISR returns to `$1014`, native code pops `R5`
  through `R0` and restores flags (`RSWD`), executes `EIS`, and returns via `PULR R7`. Cartridges
  that install a custom ISR at `$0100/$0101` (such as BurgerTime, Frogger, or Centipede) run on the
  exact same interrupt frame as hardware.
- **Trapped EXEC entry points:** when `builtin_exec` is active (always true in standard builds),
  recognized EXEC entry addresses (`$1000` to `$1FFF`) are intercepted before stepping the CP1610
  and handled in Rust. Internal trampolines live at `$1FE0` to `$1FFF` so they never collide with
  documented EXEC entry points:
  - `$1FE0`: post-title hook return target (`$500C` bit 7).
  - `$1FE8` to `$1FEA`: title-screen idle loop (`EIS; B $1FE8`).
  - `$1FEC` to `$1FEE`: EXEC game-engine main dispatch loop (`EIS; B $1FEC`).
  - `$1FF0`: callback return point (drains queued input, object, and process callbacks before
    returning to `$1FEC`).
  - `$1FF1`: synchronous callback-drain trampoline used by `$11FA` and `$17D5` so custom game loops
    drain queued EXEC object and process callbacks and return to their caller (`PULR R7`).
  - `$1FF2`: native `PULR R7` trampoline used by synchronous `$14F1` / `$14F2` / `$1523` / `$152F`
    hand-controller callbacks so nested game loops resume at their original return address.
  - `$1FF3`: native CP1610 callback return sentinel for mode-`$0C` SFX `0x077` callbacks (resumes
    SFX bytecode at `R4` after the game callback exits via `PULR R7`).
  - `$1FF4` to `$1FFF`: native CP1610 register-restore epilogues (`PULR R4..R1; PULR R7` and
    `PULR R4..R0; PULR R7`) pushed by `$17C1` and `$17C0`.
- **Main-context callback dispatch:** title exit (`$1FE8`) and periodic process, object, and
  `$035D` input callbacks (`$1FEC`) run in main context rather than rewriting ISR stack frames.
  Custom VBlank ISRs that chain to `$1126` (`JR R5`) or tail-jump to `$1127`/`$114E`/`$1150`
  (`PULR R7`) therefore keep their return stacks intact.

## Scratchpad and System RAM layout

Built-in EXEC state lives directly in Intellivision Scratchpad RAM (`$0100` to `$01EF`, 8-bit) and
System RAM (`$02F0` to `$035F`, 16-bit) so cartridges that read or poke EXEC variables directly
observe the expected addresses:

| Address | Size | Role |
|---|---|---|
| `$0100` to `$0101` | 2 bytes | VBlank ISR bidecle vector (defaults to `$1026`) |
| `$0102` | 1 byte | EXEC 20 Hz sub-frame divider (initialized to `3`; decrements `3 -> 2 -> 1 -> 0 -> 2` per VBlank) |
| `$011A` | 1 byte | Linked/attached MOB bitmask (`$16CF` sets bit `R0 & 7`, `$16D5` clears it; linked `MOB m` tracks `MOB m-1`'s `(X, Y)`) |
| `$011D` | 1 byte | Inactivity / debounce counter (decremented by `$14F1`) |
| `$011F` to `$0120` | 2 bytes | Debounced left/right hand-controller state (`$40` when idle) |
| `$0123` to `$0124` | 2 bytes | Pending inverted left/right hand-controller state (`!port_byte`) |
| `$0125` to `$0134` | 16 bytes | 8 `$5002` process slots: `[count_lo, status_and_count_hi]` (bit 7 = suspended) |
| `$013B` to `$0142` | 8 bytes | Per-MOB homing speed (`$19A8` / `$19AD`) |
| `$0143` to `$0144` | 2 bytes | Slot-0 one-shot timer callback / `$1A61`/`$1A62` resume PC |
| `$0145` | 1 byte | SFX active flag |
| `$0146` | 1 byte | Current sound priority (`0` = idle) |
| `$0147` | 1 byte | Music tempo multiplier (`0` treated as `1`) |
| `$0148` | 1 byte | Music/SFX startup or active note countdown |
| `$0149` | 1 byte | Sound mode (`0` = idle, `$02`/`$04`/`$06`/`$08`/`$0A` = music, `$0C` = SFX) |
| `$014A` | 1 byte | SFX bytecode wait countdown |
| `$014B` to `$0154` | 10 bytes | Tone sweep, vibrato, and noise sweep delta state (`$0151` = noise sweep) |
| `$0159` | 1 byte | Caller `R0` parameter passed into `$1607`/`$160A`/`$1EB4`/`$1EC4`/`$1ED5` |
| `$02F0` | 1 word | Pointer to active header's MOB GRAM table (`hdr_base + $14`, initially `$5014`; re-bootable via `$1041`) |
| `$02F1` to `$031A` | 42 words | CP1610 call stack (`R6` starts at `$02F1`, post-increment on push) |
| `$031B` | 1 word | Current EXEC object pointer (`$031D + m * 8`) set before dispatching an object callback |
| `$031D` to `$035C` | 64 words | 8 x 8-word EXEC MOB records (`+0` attr, `+1` desc ptr, `+2` X 8.8, `+3` Y 8.8, `+4` velocity, `+5` anim/flags, `+6` step/timer count, `+7` homing target or game-private word) |
| `$035D` | 1 word | Hand-controller dispatch table pointer (`[disc, keypad, action]` bidecles) |
| `$035E` | 1 word | 16-bit EXEC pseudo-random generator state |
| `$035F` | 1 word | 16-bit active sound or music script pointer |

## Subsystem walkthroughs

### 1. Boot sequence and cartridge header parsing

1. At reset (`$1000`), EXEC clears Scratchpad RAM, System RAM, and GRAM, resets the STIC, silences
   the PSG (`R8 = $3F`), sets `$02F0 = $5014` (`$5000 + $14`), `R6 = $02F1`, `$0100/$0101 = $1026`,
   and `$0102 = 3`.
2. EXEC checks early direct-boot hooks:
   - If `$4800` is mapped and neither `$0000` nor `$FFFF`, it calls `$4800` directly.
   - If `$7000` is mapped and either `$5000` is unmapped or `$7000` starts with a single `DIS`
     (`$0003`) followed by a non-`$0003` opcode (the Atarisoft and ECS-style direct-boot signature),
     it enters `$7000` directly.
3. Otherwise it parses the `$5000` to `$501B` cartridge header (also callable at runtime via `$1041`
   with `R0` or `$02F0` pointing to `secondary_hdr + $14`, as used by Bump 'n' Jump, Rocky &
   Bullwinkle, and multi-game educational cartridges):
   - `$5000/$5001`: MOB picture base (`mob_pic_base`)
   - `$5002/$5003`: periodic process table pointer (`process_table`)
   - `$5004/$5005`: program start address (`MAIN`)
   - `$5006/$5007`: background bitmap pool (`bg_pic_base`)
   - `$5008/$5009`: GRAM card-builder table (`gram_pic_base`)
   - `$500A/$500B`: copyright year byte + NUL-terminated title string (`title_ptr`)
   - `$500C`: header flags (bit 7 = run post-title hook immediately after the title NUL)
   - `$500D`: STIC border extension (`$0032`), `$500E`: display mode (`0` = Color Stack, non-zero =
     FG/BG), `$500F` to `$5012`: initial Color Stack (`$0028` to `$002B`), `$5013`: border color
     (`$002C`).
   - `$5014` to `$501B`: per-MOB GRAM byte offsets (`card * 8`, `0x000` to `0x1F8`) for MOBs `0..7`
     (for example `1F0..180` in BurgerTime, `190..1F0` with shared slot `1C0` in Frogger so cards
     `48..49` remain free for road cars, `0F0..080` in Astrosmash, and single-res `1E8`/`1E0` in
     Night Stalker).
4. On booting a header (at reset or via `$1041`), EXEC deactivates all 8 prior EXEC object
   descriptors (`[base + 1] = 0`), clears `$011A`, and hides prior STIC MOBs so secondary headers
   do not inherit stale sprites. If `$500C` bit 7 is set, EXEC calls the code right after the title
   NUL with `R5 = $1FE0` and `$1FE1` (`POST_TITLE_SKIP_RETURN`) pushed on the stack. Returning to
   `$1FE0` (`JR R5` or `PSHR R5; ...; PULR R7`) displays ivemu's built-in title screen (which
   carries no console-maker branding, and preserves BACKTAB if the hook already drew custom title
   art). Returning to `$1FE1` to `$1FE6` (such as `PULR R7`, `PULR R5; ...; PULR R7`, or
   `ADDI #3, R5; JR R5`) skips the title screen and launches `$5004` (`MAIN`) directly.
5. On entering `RunningGame`, EXEC loads the `$5002` process table, executes the `$5008` GRAM
   card-builder table, enables STIC display (`$0020`), and enters `$5004` (`MAIN`) with `R5 = $1FEC`.

### 2. `$5008` and `$1F35` GRAM card-builder bytecode

Many Mattel and licensed cartridges populate GRAM through a compressed descriptor table pointed to
by `$5008` (executed automatically on game start) or called at runtime via `JSRD R4, $1F35`.

- Word 0 holds the total card count `N` (`0..=64`) to write into `GRAM[0..N]`.
- Each subsequent entry is either 1 word (`cmd & 1 == 0`) or 2 words (`cmd & 1 == 1`, followed by
  `ext`):
  - **Copy mode (`cmd & 1 == 0`, or `cmd & 1 == 1` with `ext & 7 == 0`):**
    - `idx = (cmd >> 1) & 0x3F`: 6-bit card index in the selected source bank.
    - `invert = (cmd & 0x0080) != 0`: bitwise NOT (`^ 0xFF`) of all 8 rows.
    - `yflip = (cmd & 0x0100) != 0`: vertical row reversal.
    - `xflip = (cmd & 0x0200) != 0`: horizontal bit reversal.
    - When `cmd & 1 != 0`, `ext` supplies `count = 1 + ((ext >> 7) & 7)` consecutive source cards,
      `rot90 = (ext & 0x0008) != 0` (90-degree clockwise 8x8 rotation applied *after* `yflip` and
      `xflip`), and source selection (`ext & 0x0010` = GROM bank `(ext >> 5) & 3`, `ext & 0x0040` =
      already-built GRAM, otherwise the cartridge's `$5006` `bg_pic_base` pool).
  - **Procedural single-card modes (`cmd & 1 == 1` and `ext & 7 != 0`, always emitting 1 card):**
    - `ext & 7 == 4`: 4x4 double-pixel bitmap unpacked from 16 bits across `ext[9..3]` and
      `cmd[9..1]` into four 2-row-tall 2x2-block pairs.
    - `ext & 1 == 1` (modes `1, 3, 5, 7`): 14-bit diagonal/horizontal/vertical Huffman chain-code
      curve (`ext[9..2]` followed by `cmd[6..1]`), with `cmd[9]` fill-left, `ext[1]` rot90 CW,
      `cmd[8]` rot180, and `cmd[7]` invert.
    - `ext & 3 == 2` (modes `2, 6`): 10-bit horizontal/up/down Huffman chain-code curve (`ext[9..6]`
      followed by `cmd[6..1]`) with starting row from bit-reversed `ext[5..3]` (or `cmd[8]` when
      zero), `cmd[9]` fill-up, `ext[2] == 0` (mode 2) rot90 CCW, and `cmd[7]` invert.

### 3. Live 15-bit `$5002` process scheduler

Each entry in the `$5002` process table (up to 8 entries, terminated by a `$0000` address bidecle)
has 4 words: `[addr_lo, addr_hi, period_lo, init_status]`.

- On boot (`load_exec_proc_table` or `$17FE`), EXEC copies `period_lo` to `$0125 + k*2` and
  `init_status` to `$0126 + k*2`.
- Bit 7 (`$80`) of `$0126 + k*2` marks the slot suspended (`$1838` sets it, `$1844` clears it,
  `$1831` sets a new countdown and clears bit 7). Bits 6..0 of `$0126 + k*2` form the high 7 bits
  of a **15-bit little-endian 20 Hz countdown** together with `$0125 + k*2` (supporting multi-second
  timers such as Frog Bog's 30-second `$0258` process).
- On each 20 Hz tick (`sub_tick == 0`, every 3rd VBlank), active slots decrement their 15-bit
  counter. When a counter reaches `0`, EXEC reloads **both** `$0125 + k*2` (`period_lo`) **and**
  `$0126 + k*2` (`init_status`) from the ROM table and queues the callback for main-context
  execution at `$1FEC`.
- Because `init_status` is reloaded on expiry, entries defined with `word 3 = $80` (such as
  BurgerTime's `$52FC` level-start delay) automatically re-suspend after firing once, acting as
  hardware one-shots whenever resumed by `$1844`.
- Slot 0 additionally supports `$1A5E` (one-shot callback in `$0143/$0144`) and `$1A61`/`$1A62`
  blocking sleeps.

### 4. EXEC 8-word object engine (`$031D` to `$035C`)

During VBlank, `exec_default_isr` (and `$1154` / `$11FA` / `$17D5`) synchronizes the 8 EXEC object
records at `$031D + m*8` (`m = 0..7`) with STIC MOBs and GRAM:

- **Per-MOB GRAM slots (`$5014` to `$501B`):** EXEC assigns MOB `m` the GRAM card specified by
  cartridge header word `$5014 + m` (`(word >> 3) & 0x3F`), copying 16 rows when double-resolution
  (`YRES`, `[base + 0]` bit 6) is set or 8 rows when single-resolution is set from `$5000`
  (`mob_pic_base`) indexed by the object's ROM descriptor (`desc + 4` frame count, `desc + 5`
  starting picture index).
- **Attribute bit translation (`[base + 0]`):** verified bit-for-bit across Popeye, AD&D, Armor
  Battle, BurgerTime, Lock 'N' Chase, Shark! Shark!, Night Stalker, and Frogger:
  - bit 13 (`$2000`) -> STIC X `XSIZE` (`$0400`)
  - bit 12 (`$1000`) -> STIC X `VIS` (`$0200`)
  - bit 11 (`$0800`) -> STIC X `INTR` (`$0100`)
  - bit 10 (`$0400`) -> STIC Y `YFLIP` (`$0800`)
  - bit 9 (`$0200`) -> STIC Y `XFLIP` (`$0400`)
  - bit 8 (`$0100`) -> STIC Y `YSIZE4` (`$0200`)
  - bit 7 (`$0080`) -> STIC Y `YSIZE2` (`$0100`)
  - bit 6 (`$0040`) -> STIC Y `YRES` (`$0080`)
  - bit 5 (`$0020`) -> STIC A `PRIO` (`$2000`)
  - bit 4 (`$0010`) -> STIC A `FG[3]` (`$1000`), bits 2..0 -> STIC A `FG[2:0]`.
- **Velocity (`$0115`), software border limits (`$0116` to `$0119`), linked MOBs, `$031B`, and
  `[base + 6]` callbacks:** on each 20 Hz tick, active objects (`desc != 0`, including invisible
  timer objects with `(X, Y) == (0, 0)`) step their 8.8 `(X, Y)` positions by packed
  `(vx_i8 << 8) | vy_i8` velocity (`[base + 4]`) whenever `[base + 0]` bit 15 (`$8000`, motion
  hold) is clear. Velocity components are shifted left according to scratchpad `$0115` (initialized
  to `$0C` at header boot: `$00 -> << 2`, `$02 -> << 4`, `$04 -> << 6`, `$06 -> << 8`,
  `$09 -> << 1`, `$0C -> << 3`, `$0E -> << 5`, `$10 -> << 7`, boundary-verified against PGA Golf,
  Space Armada, Frog Bog, Space Spartans, Sub Hunt, Sea Battle, Shark! Shark!, Bump 'n' Jump,
  Astrosmash, and Buzz Bombers). Before storing each axis update, EXEC checks software bounds:
  `[desc + 0]` bit 8 selects inner X bounds (`[$0117, $0116]`, default `[$08, $A0]`) when set or
  outer off-screen bounds (`[$00, $A7]`) when clear; `[desc + 0]` bit 9 selects inner Y bounds
  (`[$0119, $0118]`, default `[$08, $60]`) when set or outer off-screen bounds (`[$00, $67]`) when
  clear. When motion would cross a limit, EXEC leaves that coordinate unchanged and, if the
  descriptor has a mapped `desc + 0` border callback, queues it with `(R0 = m, R1 = obj_m,
  R2 = edge, R3 = out_of_bounds_coord, R4 = cb, $031B = obj_m)` where `edge` is `0` (right), `1`
  (left), `2` (bottom), or `3` (top) (boundary-verified against Astrosmash, Shark! Shark!, and Buzz
  Bombers). Objects with their bit set in `$011A` (`$16CF` / `$16D5`, such as Bump 'n' Jump's
  3-layer player car and Armor Battle's 2-layer tanks) inherit `(X, Y)` from `MOB m - 1`. Whenever
  `[base + 6] > 0`, EXEC decrements it by `1`; when it reaches `0`, EXEC queues `desc + 2` without
  clobbering `[base + 4]` or `[base + 7]` (games store private state in `[base + 7]` and either stop
  velocity or re-arm `[base + 6]` inside their callback). Before invoking any object callback
  (`desc + 0`, `desc + 2`, or collision rules), EXEC writes the active object's pointer
  (`$031D + m * 8`) into `$031B`.
- **Animation stepping (`[base + 5]`):** on each 20 Hz tick, active objects whose descriptor has
  `num_frames > 1` (`[desc + 4] & $0F`) and non-zero rate (`bits 9..4`) advance their 6-bit
  accumulator (`bits 15..10`) by `rate` (with `rate == $3F` advancing every tick and keeping
  `acc = 0`). Each 64-count overflow increments the current frame index (`bits 3..0`) modulo
  `num_frames`, which EXEC also uses to select the GRAM sprite bitmap copied into the MOB's slot.
- **Activation (`$141C`) and hiding:** `$141C` marks `[base + 5]` bit 15 when an object's
  animation/timer word is non-zero; clearing an EXEC-managed object's `(X, Y)` to `(0, 0)` hides
  the corresponding STIC MOB on the next VBlank without affecting non-EXEC games.
- **Hardware collision dispatch (`desc + 6` bit 0 background and MOB rules):** on EXEC's 20 Hz
  tick, EXEC inspects each active interacting object's STIC collision latch (`$0018 + m`), then
  clears the latch. At `desc + 6`, bit 0 (`1`) indicates a background-collision bidecle (STIC
  bit 8, `$0100`) at `desc + 7..8`, followed by `(rule_val & !1) / 2` MOB-to-MOB pairs starting at
  `desc + 9` (or `desc + 7` when bit 0 is `0`). Each MOB-to-MOB pair `(w_lo, w_hi)` encodes the
  3-bit target MOB index (`0..7`) across `bit2 = (w_lo >> 8) & 1`, `bit1 = (w_lo >> 9) & 1`,
  `bit0 = (w_hi >> 8) & 1` and the 16-bit callback `(w_lo & $FF) | ((w_hi & $FF) << 8)`, dispatched
  with `(R0 = m, R1 = obj_m, R2 = desc, R3 = target_bit, R4 = cb, $031B = obj_m)`.

### 5. EXEC music and sound-effect engine (`exec_sound.rs`)

EXEC drives the AY-3-8914 PSG at 60 Hz (`$1AAD` / `$1ABD` / VBlank ISR) in two modes:

- **12-TET Music Sequencer (`$1B27` mode `$02`, `$1B5D` mode `$06`, `$1B95` mode `$0A`):**
  - Reads 10-bit words from `[$035F]` encoding a 6-bit note index (`0..=63`) and 4-bit duration code
    (`dur * 2 * tempo`, where `$0147` holds the tempo multiplier, `0` treated as `1`).
  - Supports rests (`note == 0` silences channels for the full duration), `0x3F` extended-duration
    prefix words (`(ext_dur * 16 + next_dur) * 2 * tempo`), staccato inter-note silent gaps
    (2 frames for standard notes, leaving `$0149 = $02` during the gap), mode-`$02` 3-channel
    unison, and mode-`$0A` hardware single-shot decay envelopes (`R10 = $00`, period `R4/R5 = $0C00`
    on PSG channels A and B).
  - `$1AF4` exposes the same note-word decoder to cartridge custom sequencers (returning 12-bit PSG
    period in `R0`, scaled duration in `R1`, and tempo in `R2`).
- **Mode-`$0C` SFX Bytecode Interpreter (`$1BBB`, `$1BBE`, `$1BBF`):**
  - Executes compact 1-word and 2-word sound commands at 60 Hz with priority arbitration in `$0146`
    and wait countdowns in `$014A`:
    - `0x0`/`0x4`/`0x8`/`0xC` low-nibble opcodes: tone periods (`ch = 0..2`), noise period, 16-bit
      hardware envelope period (`0xC`), and channel/mixer writes.
    - `0x1`: tone sweep / vibrato delta updates (`$014B` to `$0150`).
    - `0x3`: 2-word command skipped cleanly without corrupting stream alignment.
    - `0x5`: channel volume (`ch = 0..2`, or `ch = 3` setting all three channels simultaneously).
    - `0x7`: mixer / envelope enable (`0x37` enables envelope bit 4 on channels and writes `R10`;
      `0x77` invokes a native CP1610 callback bidecle `(lo, hi)` with `R3 = $01F0` and `R4 = ptr`,
      resuming SFX bytecode at the updated `R4` via `$1FF3` when the callback returns via `PULR R7`).
    - `0x9`/`0xB`: wait ticks (`$014A`) and delay commands.
    - `0xD`/`0xF`: 2-word noise sweep delta (`0x0F`, updating `$0151`), `0x4F`/`0x8F` timed waits,
      and `0xCF`/`0x2CF`/`0x3CF` end-of-script (only `0x2CF`, where `(w & 0x0300) == 0x0200`,
      silences PSG channels on exit; `0x0CF`/`0x1CF`/`0x3CF` let active tones and envelopes ring).
  - Built-in presets (`$1607`/`$160A` click, `$1EB4` buzz, `$1EBD`/`$1EC4` 3-chord chime, `$1ED5`
    beep, `$1F1B`/`$1F1D` 3-channel warble ring) run through the exact same interpreter, and `$1A83`
    silences PSG registers `$01F0` to `$01FD` without clearing `$0146`/`$0149`/`$014A`.

### 6. Built-in 256-card GROM (`grom.rs`)

Our built-in GROM (`$3000` to `$37FF`, 2048 bytes) is authored entirely in Rust source:

- **Cards `0` to `95`:** an original 8x8 bitmap font covering ASCII `$20` (`' '`) through `$7F`
  (with solid block card `95`).
- **Cards `96` to `255`:** geometric lines, corners, boxes, slopes, half-blocks, borders, and
  standard tile shapes drawn from scratch according to documented STIC/GROM tile roles and checked
  against how cartridges tile BACKTAB rows and columns (such as Beamrider's hangar wall slopes in
  cards `108` to `115`, gentle 1:4 / 1:3 / 1:2 diagonal slopes in `166` to `183` used by
  Astrosmash, World Championship Baseball, NASL Soccer, and TRON Deadly Discs, half-blocks and bars
  in `164`, `188` to `203`, and `206` to `208`). No pixel data is ever copied from Mattel's GROM.

## Implemented EXEC entry points

All contracts below were verified by boundary comparison (`ivemu-dev compare` and `fw-sweep` with
`forge-firmware`) against a dump of the developer's own 8 KB base Intellivision Executive ROM
(`SHA-1 5a65b922b562cb1f57dab51b73151283f0e20c7a`), watching only registers, RAM, and STIC/PSG I/O
at entry and return without reading, disassembling, or copying any ROM bytes.

| Address | Behavior |
|---|---|
| `$1041` | Re-parse secondary header at `(R0 or $02F0) - $14` and boot it |
| `$106C` | Skip title screen, clear MOBs, and launch `$5004` (`MAIN`) directly |
| `$108F` | Enable interrupts and enter EXEC main loop (`$1FEC`) |
| `$10BE` | Load `$5008` GRAM card-builder table from the active header and jump to `MAIN` |
| `$1126`, `$1127`, `$1130`, `$114E`, `$1150` | EXEC VBlank routine (`$1126` via `JR R5`; `$1127`/`$1130`/`$114E`/`$1150` tail-jumps via `PULR R7`) |
| `$1154` | Copy active EXEC MOB records to STIC `$0000` to `$001F` (`R1=2` -> 0..3, `R1=1` -> 4..7) and clear collision latches |
| `$11E6` | Run 20 Hz EXEC object motion/timer/collision step on custom ISR loops (`PULR R7`) |
| `$11FA`, `$17D5` | Drain queued EXEC object and process callbacks synchronously via `$1FF1` (`PULR R7`) |
| `$12AE`, `$12CA` | Box tolerance check stopping `[R1+4]` velocity (`$12AE`) and velocity zeroing `[R2] = 0` (`$12CA`) |
| `$141C` | Activate/recompute EXEC object `R0 & 7` (marks `[base+5]` bit 15 when non-zero) |
| `$1477` | Scaled velocity step: `delta = (R0 as i16) >> 5; R1 += delta; R0 = delta` |
| `$14B7`, `$14C3` | Blocking wait until hand-controller key/disc/action press (`$14B7` via `JR R5`, `$14C3` via `PULR R7`) |
| `$14F1`, `$14F2`, `$1523`, `$152F` | Hand-controller scanner, `$011F/$0120` debounce, and synchronous `$035D` callback dispatch (`$14F2`/`$1523` via `PULR R7`) |
| `$1607`, `$160A` | Built-in short click/tick sound effect (`$160E`, priority `$80`, envelope-decayed) |
| `$1628`, `$1629`, `$1637`, `$163D` | 2x polar-to-Cartesian `(speed, dir16) -> (vx << 8) | vy` (`R1 = vy & $FF`, diagonal coeff `180`, symmetric rounding) |
| `$1668`, `$1669`, `$166A` | Sign-extend low byte (`$1668`) or high byte (`$1669`/`$166A`) of `R0` to 16 bits |
| `$1670` | Clamp signed `R0` to two inline `[lo, hi]` words at `[R5..R5+1]` |
| `$167D`, `$169E` | Pseudo-random integer generators synced with `$035E` (`R0` bits / `0..R0`) |
| `$16B2`, `$16B4` | Copy one (`$16B2`) or `R0` (`$16B4`) 8-word EXEC MOB records into `$031D` to `$035C` |
| `$16CF`, `$16D0`, `$16D5`, `$16D6` | Set / clear bit `R0 & 7` in scratchpad `$011A` (`$16D0`/`$16D6` return via `PULR R7`) |
| `$16DB`, `$16DE`, `$16E6`, `$16E9` | Clear / set 16-bit bit `R0 & 15` (`$16DB`/`$16E6` at inline `[R5++]`; `$16DE`/`$16E9` at `[R1]` with `PULR R1; PULR R0; JR R5`) |
| `$16F7`, `$16FC`, `$170F` | Object-in-box tolerance checks (`$16F7` inline `R2` target, `$16FC` stacked target with `PULR R7`, `$170F` `[R1+7]` homing target) |
| `$1730` to `$1742` | Memory copy (`COPYMEM`), clear (`CLRMEM`, preserving `R1`), and fill (`FILLMEM`); `$1731`/`$1739`/`$1742` tail-call via `PULR R7` |
| `$1745` | Bitmask `R0 = 1 << (R0 & 15)` |
| `$174F`, `$1757`, `$1758` | Pack `(R0, R1) -> R0` and unpack signed bytes `R0 -> (R0, R1)` (`$1758` via `JR R5`) |
| `$1760`, `$1766`, `$176C`, `$1772`, `$1777`, `$17A3` | EXEC MOB helpers: descriptor, index, pointer, `(X, Y)` read, and distance |
| `$1784`, `$178C` | Squared Euclidean distance `dx^2 + dy^2` |
| `$17AE`, `$17B3`, `$17B4` | Deactivate single MOB (`[R1+1] = 0`) or all 8 MOBs |
| `$17C0`, `$17C1` | Coroutine register-save prologues (`R0..R4` / `R1..R4`) with native CP1610 restore epilogue |
| `$17FE`, `$181E`, `$181F`, `$1831`, `$1838`, `$1839`, `$1844` | Live 15-bit `$5002` process table management backed by `$0125` to `$0134` (`$181F`/`$1839` tail-call via `PULR R7`) |
| `$1853` | Fill `R0` words at `[R4++]` with `R3` (returning via `JR R5`) |
| `$1867`, `$1868`, `$186C`, `$1871`, `$187B` | Print NUL-terminated ASCII string from `R1` or inline `R5` to BACKTAB `R4` preserving all FG/BG attribute bits (`$1868` via `PULR R7`) |
| `$189E`, `$189F`, `$18AD`, `$18C5`, `$18C6`, `$18EA` | Print unsigned decimal `R0` in `R1` digits at BACKTAB `R4` (`$18EA` prints single digit via `PULR R7`) |
| `$18FF`, `$1910` | Keypad digit entry with BACKTAB echo |
| `$1937` | EXEC keypad callback helper (`JR R5`) |
| `$198D`, `$1992` | Convert between EXEC object index `0..7` (`R0`) and record base `$031D + idx*8` (`R1`) |
| `$19A1`, `$19A3`, `$19A8`, `$19A9`, `$19AD`, `$19AE`, `$19B9`, `$19BB` | Homing velocity calculation (`isqrt` + signed half-divisor rounded division), step countdown `[+6]`, target `[+7]`, speed `$013B+idx` (`$19A9`/`$19AE` via `PULR R7`; `$19B9`/`$19BB` speed-in-`R2` variants) |
| `$1A2F` | 16-direction compass angle from signed `(R0, R1)` using `1/4` and `3/4` slope thresholds (`(0, 0) -> 1`) |
| `$1A5E`, `$1A61`, `$1A62`, `$1A71` | Slot-0 timer (`$1A5E`), blocking EXEC sleep (`$1A61` inline / `$1A62` `R0`, returning via `PULR R7`), and `$1A71` indirect trampoline (`PSHR R5` then jump to `[$0143/$0144]`, supporting both `word 3 = $80` one-shots and `word 3 = $00` periodic ticks) |
| `$1A76` | Set sound priority `$0146 = R3 & $FF`, returning via `JR R4` |
| `$1A83` | Silence PSG `$01F0` to `$01FD` (mixer `$38`) without clearing `$0146`/`$0149`/`$014A` (`R4 = $01FE`, `R5 = 0`) |
| `$1AA5`, `$1AAD`, `$1ABD` | Per-frame EXEC sound tick (`$1AA5` tail-call via `PULR R7`), pre-tick, and music/SFX sequencer update (`exec_sound.rs`) |
| `$1AF4` | Read next EXEC music note word from `[$035F]`, advance `$035F`, and return 12-bit PSG period in `R0` and scaled duration in `R2` |
| `$1B27`, `$1B5D`, `$1B95` | Start EXEC 12-TET music sequence at `R5` (modes `$02`, `$06`, `$0A`, returning via `PULR R7`) |
| `$1BBB`, `$1BBE`, `$1BBF`, `$1BC2` | Start EXEC mode-`$0C` SFX bytecode script (priority `$80`, inline `[R5]`, `R3`, or `$1BC2` at `R4` with priority `R0`) |
| `$1DDB`, `$1DDC`, `$1DDF` | Square `|R0|^2`, multiply `R0 * R1 -> R2`, and multiply-accumulate `R2 += R0 * R1` with `PULR R3` |
| `$1DF8`, `$1DFB` | Signed 16-bit divide `R1 / R2 -> R0` (`$1DF8` with half-divisor rounding) |
| `$1E23` | Integer square root `R2 = isqrt(R1)` |
| `$1EAD`, `$1EB4`, `$1EBD`, `$1EBE`, `$1EC4`, `$1ED5`, `$1F1B`, `$1F1D` | Sound mode check (`$1EAD`, `JSR R4`), low buzz, 3-chord decaying chime (`$1EBE` via `PULR R7`), short beep, and 3-channel warble ring |
| `$1F35` | Runtime `$5008`-format GRAM card-builder (`JSRD R4, $1F35`, returning via `JR R4`) |

## Sources, boundaries, and remaining gaps

- **Sources:** Public Intellivision hardware documentation, cartridge header specifications,
  observed game call sites, and boundary watching against a developer's own base 8 KB EXEC dump via
  `forge-firmware` ([How it was made](../how-it-was-made.md), [Attribution](../../ATTRIBUTION.md)).
  No proprietary ROM was ever disassembled, and no EXEC or GROM bytes are in this repository.
- **Remaining gaps:**
  - Multi-digit interrupt-driven keypad entry (`$18FF` -> `$194C` / `$1951`) remains synchronous
    rather than an interactive state machine.
  - A small tail of 12 rare EXEC sub-entries seen in automated 210-ROM sweeps (`$1048`, `$107C`,
    `$11C0`, `$13DC`, `$1414`, `$143F`, `$1922`, `$194C`, `$1951`, `$1BD4`, `$1CA3`, `$1E06`) and
    linked child MOB offset tracking are still partial.
  - Advanced SFX bytecode loop/sweep registers (`$0155` to `$015C`) used by a small number of late
    titles can be refined further.
  - Upper GROM cards `96` to `255` are original geometric drawings; titles relying on bespoke
    Mattel pictorial art in upper GROM slots may differ visually from hardware.
