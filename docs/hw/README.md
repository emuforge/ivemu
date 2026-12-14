# The hardware

How the Mattel Intellivision's hardware, cartridge formats, Intellivoice add-on, and built-in
EXEC/GROM replacements work, and how ivemu emulates them in pure Rust. Each page documents
register and memory maps, step-by-step walkthroughs, public sources, and known gaps.
[Architecture](../architecture.md) explains how the parts run together.

## Hardware map

```text
  +-------------------------------------------------------------------+
  |  GI CP1610 16-bit CPU (894.9 kHz NTSC / 1.0 MHz PAL)              |
  |  [crates/iv-cp1610 -> cpu.md]                                     |
  +-----+------------------+-------------------+-------------------+--+
        |                  |                   |                   |
  +-----+--------+   +-----+--------+   +------+-------+    +------+-------+
  | STIC AY-3-8900|  | AY-3-8914 PSG|   | Intellivoice |    | Built-in EXEC|
  | $0000-$003F   |  | $01F0-$01FF  |   | $0080-$0081  |    | $1000-$1FFF  |
  | BACKTAB $0200 |  | + 2x Hand    |   | SP0256/SPB640|    | + 256-card   |
  | GROM/GRAM     |  |   Controllers|   | [ivoice.md]  |    |   GROM $3000 |
  | [stic.md]     |  | [sound,input]|   +--------------+    | [exec.md]    |
  +---------------+  +--------------+                       +--------------+
        |
  +-----+-------------------------------------------------------------+
  | Cartridges ($4800-$FFFF, Intellicart $0040-$005F, Cart RAM)       |
  | [cartridges.md]                                                   |
  +-------------------------------------------------------------------+
```

## Subsystems

- **[CP1610 CPU and memory map](cpu.md):** 10-bit opcodes, `SDBD` double-byte prefix,
  auto-incrementing `R4..R7`, interruptibility, and full 16-bit bus map.
- **[STIC video chip (AY-3-8900)](stic.md):** Color Stack, Foreground/Background, Colored Squares,
  20x12 BACKTAB, 8 MOBs with collisions, Delay X/Y, Border Extension, VBlank gating, and original
  256-card GROM.
- **[Sound (AY-3-8914 PSG)](sound.md):** `forge-ym2149` (`Chip::Ay38914`) shuffled register map,
  6-bit volume/envelope shift, period-0 wrap, GI DAC curve, and 48 kHz stereo mixing.
- **[Cartridges and memory maps](cartridges.md):** `.rom` (Intellicart/CC3), `.bin`/`.int` +
  `.cfg`, structural PCB layout inference, Intellicart banking, Mattel/ECS `$xFFF` page flipping,
  and cart RAM (`$8800..$8FFF` / `$D000..$D3FF`).
- **[Hand controllers](input.md):** 16-direction Gray-code disc, 3 side action buttons, 12-key
  keypad matrix, and front-end analog stick + `L2` overlay mapping.
- **[Intellivoice (SP0256 / SPB640)](ivoice.md):** `$0080` SP0256-012 LPC-12 synthesizer, `$0081`
  SPB640 64-entry 10-bit FIFO, and RESROM `LRQ` timing.
- **[Built-in EXEC replacement](exec.md):** native ISR wrapper, header boot, `$5008`/`$1F35` GRAM
  builder, `$5002` process scheduler, 8-object MOB engine, music/SFX sequencer, and boundary
  findings.
