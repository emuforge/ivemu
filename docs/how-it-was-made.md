# How it was made

AI agents wrote ivemu together with a person, in December 2026. It is not a port of another
emulator: the CP1610 processor (`crates/iv-cp1610`), the STIC video chip (`crates/ivemu-core/src/stic.rs`),
the AY-3-8914 sound extensions in forge (`forge-ym2149`), the Intellivoice SP0256/SPB640 voice
synthesizer (`crates/ivemu-core/src/ivoice.rs`), the 256-card GROM (`crates/ivemu-core/src/grom.rs`),
and the built-in EXEC replacement (`crates/ivemu-core/src/exec.rs`, `bus.rs`) are all written from
scratch under MPL-2.0.

The general rules are in [the harness](https://github.com/emuforge/harness/blob/main/guides/from-scratch.md).

## What the person decided, and what agents did

| The person (an owner of emuforge) | Agents |
|---|---|
| to write ivemu 100% from scratch under **MPL-2.0**, extending forge's `forge-ym2149` for the AY-3-8914 | surveyed public hardware docs and built `iv-cp1610`, `forge-ym2149` AY-3-8914 mode, `ivemu-core`, and all apps |
| to exclude *De Re Intellivision* and any disassembly or emulator source code | relied strictly on General Instrument datasheets, public hardware wiki specifications, and observed cartridge behavior |
| to draw our own original 256-card 8×8 GROM in Rust | created `crates/ivemu-core/src/grom.rs` (ASCII 0–95 plus geometric/graphic cards 96–255) |
| to include Intellivoice hardware/SP0256 LPC in v1 (with proprietary RESROM phrases silent) and defer ECS to stage 2 | built SPB640 FIFO and SP0256 LPC-12 synthesizer with RESROM LRQ timing, and documented ECS as stage 2 |
| provided the logo assets and tested against their own cartridge library | ran headless sweeps, visual checks, savestate roundtrip tests, and determinism checks |

The games are the person's own. They stay where they are and are only read.

## Which sources, and why

| Used | Not used |
|---|---|
| General Instrument *Series 1600 Microprocessor Data Manual* (1975) for the CP1610 ISA | *De Re Intellivision* |
| General Instrument datasheets for the AY-3-8900 (STIC), AY-3-8914 (PSG), and SP0256 (Narrator) | any source code of jzIntv, FreeIntv, MAME, Nostalgia, Bliss, or BizHawk |
| Public hardware register and cartridge-header documentation (`wiki.intellivision.us`) | any disassembly, listing, or raw bytes of Mattel's EXEC, GROM, Intellivoice RESROM, or ECS ROMs |
| Observed cartridge headers, memory-map structure, and EXEC call sites across retail games | `miniexec.bin` or any third-party replacement BIOS binary |

## How the EXEC replacement was built

1. **Initial v1 clean-room foundation:** the first build was constructed strictly from public
   hardware documentation and observed cartridge call sites (native CP1610 `$1004` to `$101D` ISR
   wrapper, `$4800`/`$7000` direct boot, `$5000` header parser, clean title screen without
   console-maker branding, and initial EXEC utility stubs).
2. **Boundary-watched expansion with `forge-firmware`:** once dumps of the developer's own console's
   base 8 KB EXEC ROM (`SHA-1 5a65b922b562cb1f57dab51b73151283f0e20c7a`) and 2 KB GROM
   (`SHA-1 f9608bb4ad1cfe3640d02844c7ad8e0bcd974917`) were available, `ivemu-dev` (built with
   `--features firmware`, off by default and excluded from published builds) was extended with
   `compare` (via `forge-firmware`), `fw-sweep` (multi-threaded 210-title library comparison with
   PSG envelope, note-rate, and stuck-drone fingerprinting), `fw-diff` (side-by-side PNG
   screenshots, PSG traces, GRAM/MOB diffs, and WAV audio comparison), `fw-grom` (library-wide
   upper GROM card audit), and `fw-snap` (original-EXEC attract-mode PNG/WAV capture for
   independent hardware-vs-MAME comparison).
3. **Iterative clean-room implementation:** without ever reading, disassembling, or copying a single
   byte of any proprietary ROM ([firmware rules](https://github.com/emuforge/harness/blob/main/guides/firmware.md)),
   watching only register, memory, GRAM, STIC, and PSG state at call boundaries across 210 retail
   titles drove focused batches covering:
   - Math, bit, memory, and string/number printing contracts (`$1628`/`$1629`, `$1669`/`$166A`,
     `$16DB`/`$16E6`, `$1738`, `$1758`, `$1784`/`$178C`, `$1867` to `$18C6`, `$1A2F`, `$1DDB` to
     `$1E23`).
   - Live 15-bit `$5002` process scheduler (`$0125` to `$0134`, reloading both period and word-3
     status on expiry so `word 3` bit-7 entries auto-suspend as one-shots), slot-0 timers
     (`$1A5E`/`$1A61`/`$1A62`), object management (`$141C`, `$16B2`, `$16CF`/`$16D5`,
     `$17AE`/`$17B3`, `$198D`/`$1992`), object `[base+6]` completion callbacks (`desc + 2`),
     descriptor collision dispatch (`desc + 6`), and homing velocity math (`$19A1` to `$19AD`).
   - Main-context dispatch (`$1FE8`/`$1FEC`), `$500D`/`$500E`/`$5013` header defaults, and
     synchronous `$14F1`/`$152F` hand-controller callback dispatch via `$1FF2` (`PULR R7`).
   - Mode-`$0C` SFX bytecode interpreter (`0x0`/`0x1`/`0x3`/`0x4`/`0x5` including all-channel
     `ch=3`, `0x7` envelope enable `0x37`, `0x8`/`0x9`/`0xB`/`0xC` 16-bit envelope period,
     `0xD`/`0xF` noise sweep `0x0F` / waits `0x4F`/`0x8F` / silence-on-end `0x2CF`), 12-TET music
     sequencer (`$1B27`/`$1B5D`/`$1B95` with `$0147` tempo, rests, `0x3F` extended duration,
     staccato gaps, mode-`$02` 3-channel unison, and mode-`$0A` hardware single-shot decay
     envelope), `$1AF4` note-word decoder, built-in click/buzz/chime/beep/ring effects (`$1607`,
     `$1EB4`, `$1EBD`, `$1ED5`, `$1F1B`), and `$1A83` PSG silence (`exec_sound.rs`).
   - Full `$5008`/`$1F35` GRAM builder decoding (GROM banks 0 to 3, bitwise invert, 90-degree
     clockwise rotation, flips) and exact EXEC `[base+0]` MOB attribute bit mapping into STIC
     `XSIZE`/`VIS`/`INTR`/`YFLIP`/`XFLIP`/`YSIZE4`/`YSIZE2`/`YRES`/`FG[3:0]`.
   - Independent hardware verification against MAME (`mame intv`) across 47 retail cartridges,
     fixing STIC MOB half-line base row height (`YSIZE2`/`YRES`), STIC VBlank1 register gating and
     `end_vblank()` display-enable latch timing, structural PCB inference (`4K $7000`, `12K $8000`,
     and false-`$7000` avoidance on Mattel titles), and 22 upper GROM geometric line/slope/half-block
     cards (`108` to `115`, `164`, `188` to `195`, `200` to `203`, `206` to `208`) guided solely by
     BACKTAB tiling.

Across a 900-frame automated sweep of the developer's 210-ROM library, display activation reached
210/210 on our built-in EXEC (209/210 under the original EXEC), titles matching within 2.0% pixel
difference rose to 62/209, stuck-drone audio outliers dropped from 17 to 9, and 31/47 titles in the
independent MAME hardware audit match 0.00% pixel-for-pixel on the active playfield.

## What this approach shows, and what it cannot

- **Cartridges that supply their own game engine** (Activision, Atarisoft, Imagic, Coleco, INTV
  Corp Super Pro titles, and many Mattel late-era titles) plus a broad slice of EXEC-based Mattel
  classics (Astrosmash, BurgerTime, Centipede, Beamrider, Frogger, Lock 'N' Chase, Popeye, Pinball,
  Blockade Runner, AD&D, Mission X, Beauty & the Beast) now render and produce audio cleanly on our
  built-in EXEC and GROM.
- **Remaining EXEC subsystems** (interrupt-driven multi-digit `$18FF`/`$194C` keypad entry, linked
  child MOB offsets, and automatic collision dispatch) still need further boundary iterations.
- **Exact hardware bus timing** (such as per-scanline STIC BUSRQ cycle stealing) has not been
  measured on physical silicon because no hardware debug interface was available.
