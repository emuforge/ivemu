# Intellivoice (SP0256 / SPB640)

The Intellivoice Voice Synthesis Module attaches to the cartridge port and exposes two 16-bit
registers:

- **`$0080` (SP0256-012 Narrator):**
  - Read: bit 15 = `LRQ` (Load Request; `1` = busy / cannot accept a new speech command, `0` =
    ready).
  - Write: loads a speech command (1–63 = built-in RESROM phrase index; `0x0400` / ALD commands
    and cartridge-streamed LPC speech).
- **`$0081` (SPB640 64-entry 10-bit FIFO):**
  - Read: bit 15 = FIFO full flag (`1` when 64 words are queued), bit 14 = FIFO empty flag.
  - Write: pushes a 10-bit LPC data word into the FIFO for cartridge-streamed speech.

## Clean-room implementation

Implemented in `crates/ivemu-core/src/ivoice.rs`:

- **SPB640 FIFO:** exact 64-entry 10-bit ring buffer with full/empty status bits.
- **SP0256 LPC-12 vocal tract filter:** 12-stage lattice filter driven by a pitch impulse / LFSR
  unvoiced excitation generator for cartridge-streamed LPC data.
- **Built-in RESROM phrases (1–63):** Mattel's 2 KB RESROM is proprietary copyrighted speech data
  and is not included or redistributed. When a game triggers a built-in phrase command, `ivoice`
  holds `LRQ` busy for the expected phrase window (~107,000 cycles, ~0.12 s) while outputting
  silence, so Intellivoice titles (*B-17 Bomber*, *Bomb Squad*, *Space Spartans*, *Tron: Solar
  Sailer*) boot, time their speech cues cleanly, and never hang waiting for `LRQ`.

## Sources and gaps

- Register interface and LPC lattice structure from General Instrument's SP0256 Narrator datasheet
  and public Intellivoice hardware documentation.
- Proprietary built-in RESROM phrases are silent by design.
