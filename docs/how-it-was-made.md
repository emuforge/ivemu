# How it was made

AI agents wrote ivemu together with a person, in December 2026. It is not a port of another
emulator: the CP1610 processor (`crates/iv-cp1610`), the STIC video chip
(`crates/ivemu-core/src/stic.rs`), the AY-3-8914 sound extensions in forge (`forge-ym2149`), the
Intellivoice SP0256/SPB640 voice synthesizer (`crates/ivemu-core/src/ivoice.rs`), the 256-card GROM
(`crates/ivemu-core/src/grom.rs`), and the built-in EXEC replacement
(`crates/ivemu-core/src/exec.rs`, `exec_sound.rs`, `bus.rs`) were all written from scratch under
MPL-2.0.

The general rules for from-scratch emulators and firmware replacements are in
[the harness](https://github.com/emuforge/harness/blob/main/guides/from-scratch.md) and
[how a console's own program is replaced](https://github.com/emuforge/harness/blob/main/guides/firmware.md).

## What the person decided, and what agents did

| The person (an owner of emuforge) | Agents |
|---|---|
| To write ivemu 100% from scratch under **MPL-2.0**, extending forge's `forge-ym2149` for the AY-3-8914 | Surveyed public hardware docs and implemented `iv-cp1610`, `forge-ym2149` AY-3-8914 mode, `ivemu-core`, and all apps |
| To exclude *De Re Intellivision*, any disassembly, and any other emulator's source code | Worked strictly from General Instrument data sheets, public hardware register specs, observed cartridge behavior, and boundary diffs |
| To draw an original 256-card 8x8 GROM in Rust and ship a built-in EXEC so players need only the game file | Authored `grom.rs`, `exec.rs`, `exec_sound.rs`, and the EXEC trap engine in `bus.rs` |
| To include Intellivoice SP0256 LPC hardware in v1 (with proprietary RESROM phrases silent) and defer ECS to stage 2 | Built SPB640 FIFO and SP0256 LPC-12 synthesis with accurate RESROM LRQ busy timing, and documented ECS as stage 2 |
| Supplied dumps of their own console's EXEC/GROM for boundary watching, playtested builds on real games, and provided logo assets | Built `ivemu-dev`'s `--features firmware` boundary tools (`forge-firmware`), ran iterative hardware and EXEC fix loops, wrote unit tests, and kept docs updated |

The games and firmware dumps are the person's own. They stay where they are, outside every
repository, and are only read.

## Which sources, and why

| Used | Not used |
|---|---|
| General Instrument *Series 1600 Microprocessor System (CP-1600) Users Manual* (1975) for the CP1610 ISA | *De Re Intellivision* or any leaked/confidential Mattel or GI manuals or SDKs |
| General Instrument data sheets for the AY-3-8900 (STIC), AY-3-8914 (PSG), and SP0256 (Narrator) | Any source code of jzIntv, FreeIntv, MAME, Nostalgia, Bliss, or BizHawk |
| Public hardware register, memory map, and cartridge-header specs (`wiki.intellivision.us`) | Any disassembly, listing, or raw bytes of Mattel's EXEC, GROM, Intellivoice RESROM, or ECS ROMs |
| Observed cartridge behavior and `forge-firmware` boundary watching against a developer's own console dumps | `miniexec.bin` or any third-party replacement BIOS binary |

## How it was built, step by step

### 1. Shared sound chip and core hardware bring-up

Work started with the shared sound chip in `forge`: `forge-ym2149` was extended with General
Instrument's AY-3-8914 mode (16-step hardware envelope, GI logarithmic DAC curve, period-0 wrap,
Intellivision's shuffled register layout, and direction-gated controller I/O ports A and B).

Next, the Intellivision hardware core was written in two crates:

- **`crates/iv-cp1610`:** the 10-bit CP1610 CPU, including `SDBD` double-byte data prefixing,
  auto-incrementing `R4` to `R7`, post-increment stack pushes (`PSHR`) and pre-decrement pops
  (`PULR`), `GSWD`/`RSWD` status word packing, `INTRM`/`IAK` interruptibility rules, and unit tests
  covering each instruction family.
- **`crates/ivemu-core`:** the AY-3-8900 STIC renderer (Color Stack, Foreground/Background, and
  Colored Squares modes, 20x12 BACKTAB, 8 MOBs, Delay X/Y, Border Extension, pixel-accurate
  MOB-MOB/MOB-BG/MOB-Border collisions, and Display Enable `$0020` handshake), 256-card original
  GROM, hand controllers (16-direction Gray-code disc, 3 side buttons, 12-key keypad), cartridge
  loaders (`.int`, `.bin`+`.cfg`, `.rom`, `.zip`, Mattel/ECS page flipping, Intellicart banking,
  and cart RAM), and the SPB640/SP0256 Intellivoice interface.

### 2. Initial clean-room EXEC foundation

Before touching any firmware dump, an initial built-in EXEC was written from public cartridge
header documentation and observed cartridge boot paths:

- A native CP1610 ISR wrapper at `$1004` to `$101D` so games that install custom VBlank ISRs at
  `$0100/$0101` see exact hardware stack frames and return cleanly via `$1014`.
- Direct-boot hooks at `$4800` and `$7000`, `$5000` to `$5013` header parsing, `$500C` bit-7
  post-title hooks (`$1FE0` vs `ADDI #3, R5`), a clean built-in title screen with no console-maker
  branding, and initial utility stubs.

This was enough to boot third-party games that supply their own game loop, while exposing how
deeply Mattel's own titles depend on the resident EXEC engine (process scheduling, GRAM building,
object motion, collisions, and PSG music/SFX bytecode).

### 3. Boundary-watched EXEC expansion with `forge-firmware`

Once dumps of the developer's own console's 8 KB Executive ROM
(`SHA-1 5a65b922b562cb1f57dab51b73151283f0e20c7a`) and 2 KB GROM
(`SHA-1 f9608bb4ad1cfe3640d02844c7ad8e0bcd974917`) were available, `ivemu-dev` gained a
developer-only `--features firmware` switch (off by default and excluded from every published
build). Following [the firmware rules](https://github.com/emuforge/harness/blob/main/guides/firmware.md),
the tools never read, log, or display EXEC instructions or ROM bytes; they watch only entry/exit
registers, RAM, GRAM, STIC, and PSG state at call boundaries:

- `compare`: runs a cartridge under the original EXEC and replays each EXEC call from the exact
  same state in our replacement, hiding any value matching a ROM read and following divergences
  forward to separate harmless scratch differences from game-visible bugs.
- `fw-sweep`: runs a multi-threaded library comparison against the original EXEC, ranking unhandled
  or divergent entry points, measuring frame pixel diffs, and fingerprinting PSG audio anomalies
  (missing hardware envelopes, slow note rates, and stuck drones).
- `fw-diff`: produces side-by-side PNG screenshots, BACKTAB/GRAM/MOB diffs, PSG register traces,
  and WAV waveforms for one title.
- `fw-grom` and `fw-snap`: audit upper GROM card usage via BACKTAB tiling and capture attract-mode
  reference frames/audio for closed-box hardware cross-checks.

Iterative boundary loops then built out each EXEC subsystem one verified contract at a time:

- **Math, bit, memory, and printing:** `$1628`/`$1629` 2x polar velocity tables, `$1669`/`$166A`
  sign extension, `$1670` inline clamping, `$16DB`/`$16E6` inline bit ops, `$1738` `CLRMEM`
  preserving `R1`, `$1758` tail-call unpack, `$1784`/`$178C` squared distance, `$1867` to `$18C6`
  string/decimal printing preserving FG/BG attribute bits, `$1A2F` 16-way compass angle, and
  `$1DDB` to `$1E23` multiply/divide/isqrt.
- **Main-context dispatch and controller scanning:** moving `$1FE8` title exit and `$1FEC` callback
  dispatch out of the ISR stack, applying `$500D`/`$500E`/`$5013` STIC defaults, and adding
  synchronous `$14F1`/`$152F` hand-controller callback dispatch via `$1FF2` (`PULR R7`).
- **`$5008`/`$1F35` GRAM card-builder and MOB attributes:** decoding GROM banks 0 to 3, bitwise
  invert, 90-degree clockwise rotation, flips, and exact `[base + 0]` MOB attribute bit mapping to
  STIC `XSIZE`/`VIS`/`INTR`/`YFLIP`/`XFLIP`/`YSIZE4`/`YSIZE2`/`YRES`/`FG[3:0]`.
- **EXEC sound and music engine (`exec_sound.rs`):** diagnosing slow sound effects and off-tempo
  music (observed on Frogger and Carnival) led to full `$0147` tempo scaling, rests, `0x3F`
  extended-duration prefixes, 2-frame staccato gaps, mode-`$02` 3-channel unison, mode-`$0A`
  single-shot decay envelopes, `$1AF4` note-word decoding, `$1A83` silence, built-in SFX presets
  (`$1607`, `$1EB4`, `$1EBD`, `$1ED5`, `$1F1B`), and mode-`$0C` SFX bytecode opcodes (`0x0`, `0x1`,
  `0x3` 2-word alignment, `0x5` all-channel `ch=3`, `0x7`/`0x37` envelope enable, `0xC` 16-bit
  envelope period, `0x0F` noise sweep, `0x4F`/`0x8F` waits, and `0x2CF` silence-on-end).
- **15-bit `$5002` one-shot processes and EXEC object callbacks:** playtesting BurgerTime caught a
  periodic 2-second level reset during active play. Boundary watching `$012D`/`$012E` and Frog
  Bog's `$0129`/`$012A` proved that `$5002` process slots hold 15-bit little-endian counters and
  reload both `word 2` and `word 3` from the ROM table on expiry, so `word 3 = $80` entries
  auto-suspend as one-shots. Tracing BurgerTime's pepper throw and enemy collisions likewise added
  zero-velocity `[base + 6]` countdown completion callbacks (`desc + 2`), `$141C` activation, and
  STIC collision dispatch through `desc + 6` rule tables.
- **Procedural `$5008` GRAM modes, full EXEC object engine, and gamepad keypad overlay:** comparing
  library screenshots and playtesting Bump 'n' Jump, Q*bert, Thin Ice, and Shark! Shark! closed a
  second wave of shared EXEC contracts: procedural `$5008`/`$1F35` 4x4 and chain-code GRAM modes,
  `$D000` to `$D3FF` 1 KB cart RAM, `$0102` 20 Hz VBlank divider, `$011A` (`$16CF`/`$16D5`) linked
  MOB tracking, `POST_TITLE_SKIP_RETURN` (`PULR R7` / `PULR R5`) title-skip stack convention,
  `$1041` secondary-header MOB cleanup, `$031B` active object pointer across callbacks, 20 Hz
  `desc + 6` bit-0 background and bit-accurate MOB-to-MOB collision dispatch, `[base + 5]` 6-bit
  animation accumulator stepping, `$1AF4` return registers, and deferred `$500E` FG/BG transitions.
  In the app shell (`apps/ivemu`, via `forge-keypad`), holding `L2`/`LT` opens a compact 3x4 on-screen
  Intellivision keypad navigated with the D-pad or left stick and pressed with South (`A`/`Cross`).

### 4. Hardware bugs caught by playtesting and closed-box cross-checks

Several bugs turned out to be in our hardware model rather than EXEC, caught by playtesting and
closed-box visual comparison against MAME (`mame intv`, executed only as a black box, source never
read):

- **STIC MOB vertical sizing (`YSIZE2` / `YRES`):** Centipede's playfield shift and invincible
  mushrooms exposed that AY-3-8900 MOB rows have a base height of 1 half-line (0.5 BACKTAB rows),
  so `YSIZE2` doubles to 1x BACKTAB height rather than 2x. Fixing that restored both visual
  alignment and MOB-to-BACKTAB shot collisions.
- **STIC VBlank1 register gating and `end_vblank()` latch:** latching STIC registers at the end of
  VBlank1 while keeping Display Enable writes made during a blanked screen alive into the next
  VBlank fixed titles that write `$0020` while the display is off.
- **Structural PCB inference:** detecting 4K `$7000` and 12K `$8000` direct-boot headers while
  avoiding false `$7000` triggers on Mattel titles fixed cartridges without `.cfg` metadata.
- **Upper GROM geometric cards:** inspecting Beamrider's hangar wall tiling and running `fw-grom`
  across BACKTAB layouts identified 22 upper GROM geometric line, slope, corner, and half-block
  cards (`108` to `115`, `164`, `188` to `195`, `200` to `203`, `206` to `208`) that were drawn
  from scratch in `grom.rs`.

## What this approach shows, and what it cannot

- **What it shows:** every hardware behavior and EXEC contract implemented in `ivemu-core` rests on
  public documentation, unit tests (`cargo test --workspace`), deterministic savestate roundtrips
  (`ivemu-dev reload` and `ivemu-lab steady`), and reproducible boundary observations that anyone
  with their own console dump can repeat with `ivemu-dev --features firmware`. Compatibility
  evidence lives in [the compatibility database](https://emuforge.org/emulators/ivemu/compatibility/).
- **What it cannot rule out:** because AI agents participated in writing the code, prior training
  knowledge cannot be ruled out (`ATTRIBUTION.md`). Exact per-scanline STIC BUSRQ cycle stealing
  has not been measured on physical silicon with a logic analyzer, proprietary Intellivoice RESROM
  phrases remain silent, ECS hardware is deferred to stage 2, and a few EXEC routines (such as
  interrupt-driven multi-digit `$194C`/`$1951` keypad entry) remain partial ([Status](status.md)).
