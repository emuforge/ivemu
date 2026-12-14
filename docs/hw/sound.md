# Sound (AY-3-8914 PSG)

Implemented via forge's shared `forge-ym2149` crate (`Chip::Ay38914`), mapped at `$01F0..$01FF`
(low 8 bits) and clocked 1:1 with the CP1610 CPU (`894,886.25 Hz` NTSC / `1,000,000 Hz` PAL).

## Register map (`$01F0..$01FF`)

The AY-3-8914 uses a shuffled register order compared to the standard AY-3-8910 / YM2149F:

| Address | Register | Function |
|---|---|---|
| `$01F0..$01F2` | Tone A, B, C period low | Low 8 bits of 12-bit tone period |
| `$01F3` | Envelope period low | Low 8 bits of 16-bit envelope period |
| `$01F4..$01F6` | Tone A, B, C period high | High 4 bits of 12-bit tone period (period `0` wraps to `4096`) |
| `$01F7` | Envelope period high | High 8 bits of 16-bit envelope period (period `0` wraps to `65536`) |
| `$01F8` | Mixer / I/O control | Bits `2:0` tone disable (A..C), bits `5:3` noise disable (A..C), bits `7:6` Port B/A output enable |
| `$01F9` | Noise period | 5-bit noise divider (period `0` wraps to `32`) |
| `$01FA` | Envelope shape | 4-bit GI 16-step envelope shape (`CONT`, `ATT`, `ALT`, `HOLD`) |
| `$01FB..$01FD` | Channel A, B, C volume | 6-bit volume/envelope-shift (`bits 5:4`: `00` = fixed 4-bit level, `01` = `env >> 2`, `10` = `env >> 1`, `11` = full 4-bit `env`) |
| `$01FE` | I/O Port B | Right hand controller (Player 2, active-low when configured as input) |
| `$01FF` | I/O Port A | Left hand controller (Player 1, active-low when configured as input) |

## Step-by-step walkthrough: PSG clocking and audio mixing

1. After each CP1610 instruction (or trapped EXEC call) takes `cycles` clocks,
   `Bus::step_peripherals(cycles)` steps `forge-ym2149` by `cycles` CPU clocks (8-clock internal
   prescaler -> 16 CPU cycles per tone counter step) and evaluates GI's 16-level 3 dB/step
   logarithmic DAC curve.
2. `Bus::step_peripherals` advances a fixed-point fractional accumulator (`audio_accum`) targeting
   48,000 Hz stereo `i16`, mixing the AY-3-8914 output with the Intellivoice SP0256 sample on each
   output tick.
3. In `apps/ivemu`, when **Audio Low-Pass Filter** (`audio_filter` extra) is enabled, a 1-pole
   ~4.5 kHz fixed-point RC filter softens harsh high-frequency square-wave aliasing at zero extra
   cost when turned off.

## Sources

- **General Instrument Corporation**, *AY-3-8910 / AY-3-8912 Programmable Sound Generator Data
  Manual* and public AY-3-8914 register mapping documentation.

## Known gaps and guesses

- Resampling from the CPU clock to 48 kHz uses a fixed-point sample accumulator rather than a
  band-limited BLEP synthesizer.
- The ECS expansion module's second AY-3-8917 PSG is deferred to stage 2.
