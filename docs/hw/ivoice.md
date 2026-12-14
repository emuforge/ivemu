# Intellivoice (SP0256 / SPB640)

Implemented in `crates/ivemu-core/src/ivoice.rs`. The Intellivoice Voice Synthesis Module attaches
to the cartridge slot (configurable via the **Intellivoice** menu setting, `On` by default) and
exposes two 16-bit memory-mapped registers.

## Register map (`$0080..$0081`)

| Address | Read | Write |
|---|---|---|
| `$0080` (SP0256-012 Narrator) | Bit 15 = `LRQ` (Load Request: `1` = busy / cannot accept command, `0` = ready) | Loads speech command: `1..63` = built-in RESROM phrase index; `0x0400` / ALD commands and cartridge-streamed LPC speech |
| `$0081` (SPB640 FIFO) | Bit 15 = FIFO full (`64` words queued); Bit 14 = FIFO empty | Pushes a 10-bit LPC data word into the 64-entry ring buffer |

## Synthesis model and RESROM boundary

- **SPB640 FIFO:** exact 64-entry 10-bit ring buffer with full and empty status flags.
- **SP0256-012 LPC-12 vocal tract filter:** 12-stage lattice filter driven by a pitch impulse
  generator (voiced frames) or LFSR noise excitation (unvoiced frames) for cartridge-streamed LPC
  speech frames.
- **Proprietary built-in RESROM phrases (`1..63`):** Mattel's built-in 2 KB RESROM phrase table
  is copyrighted audio data and is not included or redistributed. When a game requests a built-in
  phrase index, `Intellivoice` holds `LRQ` busy for the expected duration (~107,000 CPU cycles,
  ~0.12 s) while outputting silence, so Intellivoice titles (*B-17 Bomber*, *Bomb Squad*, *Space
  Spartans*, *Tron: Solar Sailer*) time their speech queues cleanly without hanging on `LRQ`.

## Step-by-step walkthrough: cartridge-streamed speech queue

1. At boot, an Intellivoice cartridge probes `$0080` to confirm the module is present (`LRQ = 0`).
2. To speak a streamed phrase, the cartridge polls `$0081` bit 15 (FIFO full), writes 10-bit LPC
   words into `$0081` until the SPB640 buffer has data, and triggers playback through `$0080`.
3. On each CPU step, `Bus::step_peripherals(cycles)` steps `Intellivoice`, pulling LPC parameters
   from the FIFO, advancing the 12-stage lattice filter, and mixing the resulting speech sample
   into the 48 kHz stereo output alongside the AY-3-8914 PSG.

## Sources

- **General Instrument Corporation**, *SP0256 Narrator Speech Processor Data Sheet* and public
  Intellivoice SPB640 hardware documentation.

## Known gaps and guesses

- Proprietary built-in RESROM phrases (indices `1..63`) output silence by design while preserving
  hardware `LRQ` busy timing.
- Exact analog low-pass output filtering after the SP0256 PWM DAC is approximated (and can be
  softened globally with the `Audio Low-Pass Filter` extra).
