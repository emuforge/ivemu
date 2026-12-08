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

The developer did not have a hardware debug interface into a physical Intellivision, and checking
the developer's BIOS dump hash (`ivemu-dev identify-firmware`, without reading its bytes) revealed
that the file was the 24 KB ECS EXEC-BASIC ROM rather than the 8 KB base Intellivision EXEC ROM.
Accordingly, v1's built-in EXEC replacement was developed without running a base EXEC dump:

1. **Native CP1610 interrupt wrapper (`$1004–$101D`):** written from scratch using the documented
   hardware interrupt vector (`$1004`) and stack-frame contract (saving `R0–R5` and status flags,
   setting `R5 = $1014`, jumping through the bidecle ISR pointer at `$0100/$0101`, and restoring via
   `$1014`).
2. **Cartridge boot & header contract:** supports `$4800` and `$7000` direct-boot carts, standard
   `$5000` headers (and `$1041` header re-boot via `$02F0`), `$500C` bit-7 post-title hooks
   (including `ADDI #3, R5; JR R5` title-skip hooks), and a clean built-in title screen with no
   console-maker branding.
3. **Observed EXEC entry points:** `ivemu-dev survey` and `ivemu-dev inspect` revealed which EXEC
   routines retail cartridges call, what arguments they pass, and whether they return via `JR R5`,
   `JR R4` (`$1F35`), or `PULR R7` (`$1BBB`, `$1BBE`, `$1BBF`).

When a developer with a dump of their own base 8 KB Intellivision EXEC ROM builds `ivemu-dev` with
`--features firmware`, `forge-firmware` can be used to compare EXEC boundary behavior without
exposing ROM bytes ([firmware rules](https://github.com/emuforge/harness/blob/main/guides/firmware.md)).

## What this approach shows, and what it cannot

- **Cartridges that supply their own game engine** (Activision, Atarisoft, Imagic, Coleco, INTV
  Corp Super Pro titles, and many Mattel late-era titles) exercise the CP1610, STIC, PSG, and
  hand controllers directly and can be verified end-to-end.
- **Cartridges built heavily on Mattel's EXEC game engine** (its object-motion loop, built-in
  collision dispatcher, and music sequencer) need further EXEC engine work and ideally boundary
  verification against a developer's own 8 KB base EXEC dump.
- **Exact hardware bus timing** (such as per-scanline STIC BUSRQ cycle stealing) has not been
  measured on physical silicon because no hardware debug interface was available.
