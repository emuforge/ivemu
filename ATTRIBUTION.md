# Attribution

**ivemu is our own implementation, written from public documentation, tests, and
black-box observations**, under MPL-2.0 (`COPYING`). It is not called a clean
room: AI agents wrote it with a person, and what they learned in their training
cannot be ruled out. It is not ported from any other Intellivision emulator's
source code. The way it is made is in
[the harness](https://github.com/emuforge/harness/blob/main/guides/from-scratch.md),
and [How it was made](docs/how-it-was-made.md) records the decisions and steps.

It rests on the research of many people. They have no part in ivemu: please report
its problems here, and not to them.

## Sources used (facts only)

- **General Instrument Corporation**, *Series 1600 Microprocessor System
  (CP-1600) Users Manual* (May 1975): CP1610/CP1600 instruction encodings,
  register model, `SDBD` double-byte data prefix, auto-increment addressing,
  status flags, interrupt handling, and cycle timings.
- **General Instrument Corporation**, *AY-3-8910 / AY-3-8912 Programmable Sound
  Generator Data Manual* and public AY-3-8914 register mapping notes: tone,
  noise, 16-step envelope, volume DAC, and controller I/O port behavior (implemented
  in `forge-ym2149`).
- **General Instrument Corporation**, *SP0256 Narrator Speech Processor Data
  Sheet* and public Intellivoice hardware notes: LPC-12 vocal tract filter,
  microsequencer instructions, and SPB640 FIFO interface (proprietary RESROM
  phrase data is omitted).
- **Intellivision Wiki and public community hardware documentation** (facts only):
  STIC (AY-3-8900) register layout, Color Stack and Foreground/Background modes,
  MOB attributes and collision registers, NTSC/PAL timing, memory map, hand
  controller bit encoding, and `.int`/`.bin`+`.cfg`/`.rom` cartridge formats.
- **EXEC and GROM replacements:** Written from scratch in Rust/CP1610 source
  from public cartridge header and EXEC interface documentation, observed game
  behavior, and (where available) boundary watching of a developer's own dump via
  `ivemu-dev --features firmware` and `forge-firmware`. Never disassembled; none
  of Mattel's EXEC, GROM, or Intellivoice RESROM bytes are in this repository.
  Only known-good SHA-1 hashes are kept as facts for `ivemu-dev`.

## What was not used

- The source code of jzIntv, FreeIntv, MAME (`intv`, `stic`, `cp1610`, `sp0256`),
  Nostalgia, Bliss, BizHawk, or any other Intellivision emulator, in any language
  or form (including HDL/FPGA cores).
- *De Re Intellivision* or any confidential or leaked Mattel/GI manuals or SDKs.
- jzIntv's `miniexec.bin` or any disassembly, listing, or raw bytes of Mattel's
  EXEC, GROM, Intellivoice RESROM, or ECS ROMs.

## Tools and shared crates

| What | By | License | Used for |
|---|---|---|---|
| [forge](https://github.com/emuforge/forge) | emuforge contributors | MPL-2.0 | App shell, menu, savestates, PSG (`forge-ym2149`), firmware watcher (`forge-firmware`), lab (`forge-sweep`), libretro, and WebAssembly adapters |
| **MAME** (closed-box execution only, source never read) | MAME contributors | BSD-3-Clause / GPL-2.0+ | Running our own probe ROMs to cross-check hardware behavior |
| **No-Intro** (<https://no-intro.org>) | No-Intro contributors | names only | Release names in `apps/ivemu-lab/games.tsv`; hashes are computed from a person's own files |

- **The `pulseaudio` crate** by Colin Marc (MIT) is used via `forge` for Linux sound.
- **The gamepad mappings** in `gilrs` come from the SDL game controller database.
- This software is based in part on the work of the Independent JPEG Group (through
  the `jpeg-encoder` crate, which writes screenshots).
