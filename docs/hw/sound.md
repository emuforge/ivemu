# Sound (AY-3-8914 PSG)

The Intellivision uses General Instrument's AY-3-8914 Programmable Sound Generator, mapped at
`$01F0–$01FF` (low 8 bits) and clocked at the CP1610 CPU rate (`894,886.25 Hz` NTSC, `1,000,000 Hz`
PAL).

## Shared implementation in forge

ivemu uses forge's `forge-ym2149` crate configured with `Chip::Ay38914`, which implements the
hardware differences between the AY-3-8914 and the AY-3-8910 / YM2149:

- **Shuffled register map (`$01F0–$01FF`):**
  - `$01F0–$01F2`: Channel A, B, C tone period low 8 bits.
  - `$01F3`: Envelope period low 8 bits.
  - `$01F4–$01F6`: Channel A, B, C tone period high 4 bits.
  - `$01F7`: Envelope period high 8 bits.
  - `$01F8`: Mixer / I/O port direction control (bits 0–2 tone disable, bits 3–5 noise disable,
    bits 6–7 port A/B output mode).
  - `$01F9`: Noise period (5 bits).
  - `$01FA`: Envelope shape (4 bits, 16-step GI counter).
  - `$01FB–$01FD`: Channel A, B, C 6-bit amplitude / envelope-shift control (`bits 5–4`: `00` =
    fixed 4-bit volume, `01` = `env >> 2`, `10` = `env >> 1`, `11` = full 4-bit `env`).
  - `$01FE–$01FF`: I/O ports B (right hand controller) and A (left hand controller).
- **Period-0 behavior:** Tone period `0` wraps to `4096`, noise period `0` to `32`, and envelope
  period `0` to `65536`.
- **Clocking and DAC:** 8-clock prescaler (16 cycles per full tone cycle) and 16-level GI 3 dB/step
  logarithmic DAC.

## Mixing

`Bus::step_peripherals()` clocks the AY-3-8914 1:1 with CPU cycles and resamples to 48,000 Hz
interleaved stereo `i16`, mixing PSG output with the Intellivoice SP0256 speech output.

## Sources and gaps

- Implemented in `forge-ym2149` (`Chip::Ay38914`) from GI's AY-3-8910/8914 datasheets and public
  Intellivision PSG register documentation.
- Resampling uses a fixed-point sample accumulator rather than a band-limited BLEP filter.
